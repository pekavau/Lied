//! Integration tests for issue #7 (File upload / download + MinIO streaming).
//! Spins a real Postgres **and** a real MinIO via `testcontainers`, drives the
//! axum router with `tower::ServiceExt::oneshot`, and asserts the acceptance
//! criteria end to end:
//!   - upload to a voice and to a full score, stored at the derived key;
//!   - download returns byte-identical content; `Range` → 206 partial;
//!   - oversize upload → 413; unsupported mime → 415;
//!   - replace inserts a new row + soft-deletes the old, chain intact;
//!   - cross-org access → 404; every write audited.

mod common;

use std::sync::Arc;

use lied::auth;
use lied::config::{AppConfig, Secret};
use lied::domain::{arrangement, membership, organization, user, voice};
use lied::state::AppState;
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

const BOUNDARY: &str = "X-LIED-TEST-BOUNDARY";

/// Holds both servers (kept alive for the test) plus the wired app/state.
struct Ctx {
    _pg: common::SharedServer,
    _store: common::SharedServer,
    pool: PgPool,
    app: axum::Router,
    state: AppState,
}

impl Ctx {
    async fn new(max_upload_bytes: u64) -> Self {
        Self::build(max_upload_bytes, 50).await
    }

    async fn build(max_upload_bytes: u64, max_files_per_voice: u32) -> Self {
        // --- Postgres ---
        let (pg, pool) = common::test_db().await;

        // --- MinIO ---
        // Object storage: the pinned RustFS image (tests/common).
        let (store, endpoint, bucket) = common::test_bucket().await;

        let config = test_config(endpoint, bucket, max_upload_bytes, max_files_per_voice);
        let state = test_state(pool.clone(), config);

        // Create the bucket the app will write to.
        state
            .s3
            .create_bucket()
            .bucket(&state.config.s3_bucket)
            .send()
            .await
            .expect("create bucket");

        let app = lied::routes::build_router(state.clone());
        Self {
            _pg: pg,
            _store: store,
            pool,
            app,
            state,
        }
    }
}

fn test_config(
    s3_endpoint: String,
    s3_bucket: String,
    max_upload_bytes: u64,
    max_files_per_voice: u32,
) -> AppConfig {
    AppConfig {
        bind_addr: "127.0.0.1:0".parse().unwrap(),
        database_url: Secret::from("postgres://unused/unused".to_string()),
        s3_endpoint,
        s3_bucket,
        s3_access_key_id: Secret::from(common::ACCESS_KEY.to_string()),
        s3_secret_access_key: Secret::from(common::SECRET_KEY.to_string()),
        s3_region: "us-east-1".to_string(),
        s3_version_retention_days: 30,
        jwt_signing_key: Secret::from("test-signing-key-material-for-file-tests".to_string()),
        jwt_lifetime_days: 30,
        max_upload_bytes,
        max_request_bytes: 256 * 1024,
        max_files_per_voice,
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

// --- fixtures (via the domain layer, like tests/arrangements.rs) ---

async fn seed_org_archivist(state: &AppState, name: &str, username: &str) -> (Uuid, String) {
    let org_id = Uuid::now_v7();
    let slug = organization::slugify(name);
    organization::create(&state.db, org_id, name, &slug, None)
        .await
        .expect("org");
    let hash = auth::password::hash_password("pw").expect("hash");
    let uid = Uuid::now_v7();
    user::create(
        &state.db,
        uid,
        &user::slugify(username),
        username,
        None,
        Some(&hash),
        username,
        false,
        None,
    )
    .await
    .expect("user");
    membership::create(
        &state.db,
        Uuid::now_v7(),
        uid,
        org_id,
        membership::MembershipFields {
            role: membership::Role::Archivist,
            instrument_ids: &[],
            is_principal: false,
            principal_instrument_ids: &[],
        },
        None,
    )
    .await
    .expect("membership");
    let (token, _) = state.jwt_keyring.mint(uid, None).expect("token");
    (org_id, token)
}

async fn seed_arrangement(state: &AppState, org_id: Uuid, title: &str) -> Uuid {
    let id = Uuid::now_v7();
    arrangement::create(
        &state.db,
        id,
        org_id,
        &arrangement::slugify(title),
        arrangement::ArrangementFields {
            title,
            work_id: None,
            instrumentation: None,
            arranger: None,
            publisher: None,
            purchase_date: None,
            license_notes: None,
            copy_count_allowed: None,
            status: lied::domain::arrangement::ArrangementStatus::Active,
            duration_seconds: None,
            difficulty: None,
            difficulty_ratings: None,
            difficulty_notes: None,
        },
        None,
    )
    .await
    .expect("arrangement");
    id
}

async fn seed_voice(state: &AppState, arr_id: Uuid, name: &str) -> Uuid {
    let id = Uuid::now_v7();
    let instrument_id = sqlx::query_scalar!(r#"SELECT id FROM instrument ORDER BY key LIMIT 1"#)
        .fetch_one(&state.db)
        .await
        .expect("instrument");
    voice::create(
        &state.db,
        id,
        arr_id,
        name,
        &voice::slugify(name),
        &[instrument_id],
        lied::domain::voice::NewPartNumber::Set(None),
        None,
    )
    .await
    .expect("voice");
    id
}

// --- HTTP helpers ---

fn multipart_upload(
    uri: &str,
    token: &str,
    filename: &str,
    mime: &str,
    bytes: &[u8],
) -> axum::http::Request<axum::body::Body> {
    let mut body = Vec::new();
    body.extend_from_slice(format!("--{BOUNDARY}\r\n").as_bytes());
    body.extend_from_slice(
        format!("Content-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\n")
            .as_bytes(),
    );
    body.extend_from_slice(format!("Content-Type: {mime}\r\n\r\n").as_bytes());
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());

    axum::http::Request::builder()
        .method("POST")
        .uri(uri)
        .header(axum::http::header::AUTHORIZATION, format!("Bearer {token}"))
        .header(
            axum::http::header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={BOUNDARY}"),
        )
        .body(axum::body::Body::from(body))
        .unwrap()
}

fn get_request(uri: &str, token: &str) -> axum::http::Request<axum::body::Body> {
    axum::http::Request::builder()
        .method("GET")
        .uri(uri)
        .header(axum::http::header::AUTHORIZATION, format!("Bearer {token}"))
        .body(axum::body::Body::empty())
        .unwrap()
}

async fn body_bytes(resp: axum::response::Response) -> Vec<u8> {
    axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap()
        .to_vec()
}

async fn body_json(resp: axum::response::Response) -> serde_json::Value {
    serde_json::from_slice(&body_bytes(resp).await).unwrap()
}

async fn audit_count(pool: &PgPool, action: &str) -> i64 {
    sqlx::query_scalar(r#"SELECT count(*) FROM audit_log WHERE action = $1"#)
        .bind(action)
        .fetch_one(pool)
        .await
        .unwrap()
}

const PDF: &[u8] = b"%PDF-1.4\n1 0 obj<<>>endobj\ntrailer<<>>\n%%EOF\n";

// ---------------------------------------------------------------------------

#[tokio::test]
async fn upload_to_a_voice_then_download_roundtrips_bytes_and_audits() {
    let ctx = Ctx::new(200 * 1024 * 1024).await;
    let (org_id, token) = seed_org_archivist(&ctx.state, "Org", "arch").await;
    let arr_id = seed_arrangement(&ctx.state, org_id, "Overture").await;
    let voice_id = seed_voice(&ctx.state, arr_id, "Flute 1").await;

    let up = ctx
        .app
        .clone()
        .oneshot(multipart_upload(
            &format!("/v1/orgs/{org_id}/arrangements/{arr_id}/voices/{voice_id}/files"),
            &token,
            "part.pdf",
            "application/pdf",
            PDF,
        ))
        .await
        .unwrap();
    assert_eq!(up.status(), axum::http::StatusCode::CREATED);
    let created = body_json(up).await;
    assert_eq!(created["name"], "part");
    assert_eq!(created["format"], "pdf");
    assert_eq!(created["voiceId"], voice_id.to_string());
    let file_id = Uuid::parse_str(created["id"].as_str().unwrap()).unwrap();

    let down = ctx
        .app
        .clone()
        .oneshot(get_request(
            &format!("/v1/orgs/{org_id}/arrangements/{arr_id}/voices/{voice_id}/files/{file_id}"),
            &token,
        ))
        .await
        .unwrap();
    assert_eq!(down.status(), axum::http::StatusCode::OK);
    assert_eq!(
        down.headers()
            .get(axum::http::header::CONTENT_TYPE)
            .unwrap(),
        "application/pdf"
    );
    assert_eq!(body_bytes(down).await, PDF);
    assert_eq!(audit_count(&ctx.pool, "file.create").await, 1);
}

#[tokio::test]
async fn upload_to_a_full_score_and_download() {
    let ctx = Ctx::new(200 * 1024 * 1024).await;
    let (org_id, token) = seed_org_archivist(&ctx.state, "Org", "arch").await;
    let arr_id = seed_arrangement(&ctx.state, org_id, "Symphony").await;

    let up = ctx
        .app
        .clone()
        .oneshot(multipart_upload(
            &format!("/v1/orgs/{org_id}/arrangements/{arr_id}/files"),
            &token,
            "full-score.pdf",
            "application/pdf",
            PDF,
        ))
        .await
        .unwrap();
    assert_eq!(up.status(), axum::http::StatusCode::CREATED);
    let created = body_json(up).await;
    assert!(created["voiceId"].is_null());
    let file_id = Uuid::parse_str(created["id"].as_str().unwrap()).unwrap();

    let down = ctx
        .app
        .clone()
        .oneshot(get_request(
            &format!("/v1/orgs/{org_id}/arrangements/{arr_id}/files/{file_id}"),
            &token,
        ))
        .await
        .unwrap();
    assert_eq!(down.status(), axum::http::StatusCode::OK);
    assert_eq!(body_bytes(down).await, PDF);
}

#[tokio::test]
async fn download_honors_range_requests() {
    let ctx = Ctx::new(200 * 1024 * 1024).await;
    let (org_id, token) = seed_org_archivist(&ctx.state, "Org", "arch").await;
    let arr_id = seed_arrangement(&ctx.state, org_id, "Overture").await;

    let up = ctx
        .app
        .clone()
        .oneshot(multipart_upload(
            &format!("/v1/orgs/{org_id}/arrangements/{arr_id}/files"),
            &token,
            "score.pdf",
            "application/pdf",
            PDF,
        ))
        .await
        .unwrap();
    let file_id = Uuid::parse_str(body_json(up).await["id"].as_str().unwrap()).unwrap();

    let req = axum::http::Request::builder()
        .method("GET")
        .uri(format!(
            "/v1/orgs/{org_id}/arrangements/{arr_id}/files/{file_id}"
        ))
        .header(axum::http::header::AUTHORIZATION, format!("Bearer {token}"))
        .header(axum::http::header::RANGE, "bytes=0-7")
        .body(axum::body::Body::empty())
        .unwrap();
    let resp = ctx.app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), axum::http::StatusCode::PARTIAL_CONTENT);
    assert!(resp
        .headers()
        .get(axum::http::header::CONTENT_RANGE)
        .is_some());
    assert_eq!(body_bytes(resp).await, &PDF[0..8]);
}

#[tokio::test]
async fn oversize_upload_is_rejected_with_413() {
    let ctx = Ctx::new(8).await; // 8-byte ceiling
    let (org_id, token) = seed_org_archivist(&ctx.state, "Org", "arch").await;
    let arr_id = seed_arrangement(&ctx.state, org_id, "Overture").await;

    let resp = ctx
        .app
        .clone()
        .oneshot(multipart_upload(
            &format!("/v1/orgs/{org_id}/arrangements/{arr_id}/files"),
            &token,
            "score.pdf",
            "application/pdf",
            PDF, // > 8 bytes
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), axum::http::StatusCode::PAYLOAD_TOO_LARGE);

    // The orphaned DB row was rolled back (soft-deleted), so a re-upload of
    // the same name does not 409.
    let live: i64 = sqlx::query_scalar(
        r#"SELECT count(*) FROM file WHERE arrangement_id = $1 AND deleted_at IS NULL"#,
    )
    .bind(arr_id)
    .fetch_one(&ctx.pool)
    .await
    .unwrap();
    assert_eq!(live, 0);
}

#[tokio::test]
async fn unsupported_mime_is_rejected_with_415() {
    let ctx = Ctx::new(200 * 1024 * 1024).await;
    let (org_id, token) = seed_org_archivist(&ctx.state, "Org", "arch").await;
    let arr_id = seed_arrangement(&ctx.state, org_id, "Overture").await;

    let resp = ctx
        .app
        .clone()
        .oneshot(multipart_upload(
            &format!("/v1/orgs/{org_id}/arrangements/{arr_id}/files"),
            &token,
            "evil.zip",
            "application/zip",
            b"PK\x03\x04",
        ))
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        axum::http::StatusCode::UNSUPPORTED_MEDIA_TYPE
    );
}

#[tokio::test]
async fn replacing_a_file_creates_new_row_soft_deletes_old_and_serves_new_bytes() {
    let ctx = Ctx::new(200 * 1024 * 1024).await;
    let (org_id, token) = seed_org_archivist(&ctx.state, "Org", "arch").await;
    let arr_id = seed_arrangement(&ctx.state, org_id, "Overture").await;

    let up = ctx
        .app
        .clone()
        .oneshot(multipart_upload(
            &format!("/v1/orgs/{org_id}/arrangements/{arr_id}/files"),
            &token,
            "score.pdf",
            "application/pdf",
            PDF,
        ))
        .await
        .unwrap();
    let old_id = Uuid::parse_str(body_json(up).await["id"].as_str().unwrap()).unwrap();

    let new_bytes = b"%PDF-1.7\nREPLACED CONTENT\n%%EOF\n";
    let req = multipart_upload(
        &format!("/v1/orgs/{org_id}/arrangements/{arr_id}/files/{old_id}"),
        &token,
        "score.pdf",
        "application/pdf",
        new_bytes,
    );
    // Same builder, but the verb must be PUT.
    let (mut parts, body) = req.into_parts();
    parts.method = axum::http::Method::PUT;
    let resp = ctx
        .app
        .clone()
        .oneshot(axum::http::Request::from_parts(parts, body))
        .await
        .unwrap();
    assert_eq!(resp.status(), axum::http::StatusCode::OK);
    let new_file = body_json(resp).await;
    let new_id = Uuid::parse_str(new_file["id"].as_str().unwrap()).unwrap();
    assert_ne!(new_id, old_id);

    // Old row soft-deleted, exactly one live row remains.
    let old_deleted: Option<chrono::DateTime<chrono::Utc>> =
        sqlx::query_scalar(r#"SELECT deleted_at FROM file WHERE id = $1"#)
            .bind(old_id)
            .fetch_one(&ctx.pool)
            .await
            .unwrap();
    assert!(old_deleted.is_some(), "old row should be soft-deleted");
    let live: i64 = sqlx::query_scalar(
        r#"SELECT count(*) FROM file WHERE arrangement_id = $1 AND deleted_at IS NULL"#,
    )
    .bind(arr_id)
    .fetch_one(&ctx.pool)
    .await
    .unwrap();
    assert_eq!(live, 1);

    // Download serves the new bytes.
    let down = ctx
        .app
        .clone()
        .oneshot(get_request(
            &format!("/v1/orgs/{org_id}/arrangements/{arr_id}/files/{new_id}"),
            &token,
        ))
        .await
        .unwrap();
    assert_eq!(body_bytes(down).await, new_bytes);
    assert_eq!(audit_count(&ctx.pool, "file.replace").await, 1);
}

#[tokio::test]
async fn a_file_is_not_reachable_through_another_orgs_path() {
    let ctx = Ctx::new(200 * 1024 * 1024).await;
    let (org_a, token_a) = seed_org_archivist(&ctx.state, "Org A", "arch_a").await;
    let arr_id = seed_arrangement(&ctx.state, org_a, "Org A Piece").await;
    let up = ctx
        .app
        .clone()
        .oneshot(multipart_upload(
            &format!("/v1/orgs/{org_a}/arrangements/{arr_id}/files"),
            &token_a,
            "secret.pdf",
            "application/pdf",
            PDF,
        ))
        .await
        .unwrap();
    let file_id = Uuid::parse_str(body_json(up).await["id"].as_str().unwrap()).unwrap();

    let (org_b, token_b) = seed_org_archivist(&ctx.state, "Org B", "arch_b").await;
    let resp = ctx
        .app
        .clone()
        .oneshot(get_request(
            &format!("/v1/orgs/{org_b}/arrangements/{arr_id}/files/{file_id}"),
            &token_b,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), axum::http::StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn replacing_with_a_different_format_is_rejected() {
    // Regression: replace must keep the original's format, otherwise the bytes
    // (e.g. PNG) would be stored under a PDF identity at the `.pdf` key.
    let ctx = Ctx::new(200 * 1024 * 1024).await;
    let (org_id, token) = seed_org_archivist(&ctx.state, "Org", "arch").await;
    let arr_id = seed_arrangement(&ctx.state, org_id, "Suite").await;

    let up = ctx
        .app
        .clone()
        .oneshot(multipart_upload(
            &format!("/v1/orgs/{org_id}/arrangements/{arr_id}/files"),
            &token,
            "score.pdf",
            "application/pdf",
            PDF,
        ))
        .await
        .unwrap();
    let file_id = Uuid::parse_str(body_json(up).await["id"].as_str().unwrap()).unwrap();

    // PUT a PNG over the PDF → 409 Conflict (format mismatch).
    let req = multipart_upload(
        &format!("/v1/orgs/{org_id}/arrangements/{arr_id}/files/{file_id}"),
        &token,
        "score.png",
        "image/png",
        b"\x89PNG\r\n\x1a\n",
    );
    let (mut parts, body) = req.into_parts();
    parts.method = axum::http::Method::PUT;
    let resp = ctx
        .app
        .clone()
        .oneshot(axum::http::Request::from_parts(parts, body))
        .await
        .unwrap();
    assert_eq!(resp.status(), axum::http::StatusCode::CONFLICT);

    // The original PDF is untouched and still downloads byte-identically.
    let down = ctx
        .app
        .clone()
        .oneshot(get_request(
            &format!("/v1/orgs/{org_id}/arrangements/{arr_id}/files/{file_id}"),
            &token,
        ))
        .await
        .unwrap();
    assert_eq!(down.status(), axum::http::StatusCode::OK);
    assert_eq!(body_bytes(down).await, PDF);
}

#[tokio::test]
async fn an_unsatisfiable_range_returns_416() {
    // Regression: a Range outside the object must 416, not 500.
    let ctx = Ctx::new(200 * 1024 * 1024).await;
    let (org_id, token) = seed_org_archivist(&ctx.state, "Org", "arch").await;
    let arr_id = seed_arrangement(&ctx.state, org_id, "Suite").await;

    let up = ctx
        .app
        .clone()
        .oneshot(multipart_upload(
            &format!("/v1/orgs/{org_id}/arrangements/{arr_id}/files"),
            &token,
            "score.pdf",
            "application/pdf",
            PDF, // ~47 bytes
        ))
        .await
        .unwrap();
    let file_id = Uuid::parse_str(body_json(up).await["id"].as_str().unwrap()).unwrap();

    let req = axum::http::Request::builder()
        .method("GET")
        .uri(format!(
            "/v1/orgs/{org_id}/arrangements/{arr_id}/files/{file_id}"
        ))
        .header(axum::http::header::AUTHORIZATION, format!("Bearer {token}"))
        .header(axum::http::header::RANGE, "bytes=100000-200000")
        .body(axum::body::Body::empty())
        .unwrap();
    let resp = ctx.app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), axum::http::StatusCode::RANGE_NOT_SATISFIABLE);
}

/// `LIED_MAX_FILES_PER_VOICE` on `/v1` (#45), at a low configured ceiling.
/// The full score is capped like a voice; each bucket counts on its own; a
/// replace at the ceiling succeeds; a soft-deleted file frees its place.
#[tokio::test]
async fn a_full_score_or_voice_refuses_new_files_with_409() {
    let ctx = Ctx::build(200 * 1024 * 1024, 2).await;
    let (org_id, token) = seed_org_archivist(&ctx.state, "Org", "arch").await;
    let arr_id = seed_arrangement(&ctx.state, org_id, "Suite").await;
    let voice_id = seed_voice(&ctx.state, arr_id, "Flute 1").await;
    let score = format!("/v1/orgs/{org_id}/arrangements/{arr_id}/files");
    let voice = format!("/v1/orgs/{org_id}/arrangements/{arr_id}/voices/{voice_id}/files");
    let send = |request: axum::http::Request<axum::body::Body>| {
        let app = ctx.app.clone();
        async move { app.oneshot(request).await.unwrap() }
    };
    let upload =
        |uri: &str, name: &str| multipart_upload(uri, &token, name, "application/pdf", PDF);

    let first = send(upload(&score, "a.pdf")).await;
    assert_eq!(first.status(), axum::http::StatusCode::CREATED);
    let a = body_json(first).await["id"].as_str().unwrap().to_string();
    let second = send(upload(&score, "b.pdf")).await;
    assert_eq!(second.status(), axum::http::StatusCode::CREATED);
    let b = body_json(second).await["id"].as_str().unwrap().to_string();

    let refused = send(upload(&score, "c.pdf")).await;
    assert_eq!(refused.status(), axum::http::StatusCode::CONFLICT);
    let problem = body_json(refused).await;
    assert!(
        problem["detail"]
            .as_str()
            .unwrap()
            .contains("maximum of 2 files"),
        "{problem}"
    );
    assert_eq!(audit_count(&ctx.pool, "file.create").await, 2);

    // Another bucket is not affected by the full score.
    let in_voice = send(upload(&voice, "part.pdf")).await;
    assert_eq!(in_voice.status(), axum::http::StatusCode::CREATED);

    // A replace at the ceiling is an identity swap and goes through.
    let (mut parts, body) = upload(&format!("{score}/{a}"), "a.pdf").into_parts();
    parts.method = axum::http::Method::PUT;
    let replaced = send(axum::http::Request::from_parts(parts, body)).await;
    assert_eq!(replaced.status(), axum::http::StatusCode::OK);

    // Soft-deleting b frees its place.
    let delete = axum::http::Request::builder()
        .method("DELETE")
        .uri(format!("{score}/{b}"))
        .header(axum::http::header::AUTHORIZATION, format!("Bearer {token}"))
        .body(axum::body::Body::empty())
        .unwrap();
    assert_eq!(
        send(delete).await.status(),
        axum::http::StatusCode::NO_CONTENT
    );
    let after = send(upload(&score, "c.pdf")).await;
    assert_eq!(after.status(), axum::http::StatusCode::CREATED);
}

/// Concurrent creates cannot overshoot the ceiling: the count and the insert
/// are one step per voice (#45).
#[tokio::test]
async fn concurrent_creates_stop_at_the_ceiling() {
    let ctx = Ctx::new(200 * 1024 * 1024).await;
    let (org_id, _) = seed_org_archivist(&ctx.state, "Org", "arch").await;
    let arr_id = seed_arrangement(&ctx.state, org_id, "Suite").await;
    let voice_id = seed_voice(&ctx.state, arr_id, "Flute 1").await;
    let names: Vec<String> = (0..6).map(|n| format!("part-{n}")).collect();
    let creates = names.iter().map(|name| {
        lied::domain::file::create(
            &ctx.pool,
            Uuid::now_v7(),
            lied::domain::file::NewFile {
                arrangement_id: arr_id,
                voice_id: Some(voice_id),
                name,
                format: lied::domain::file::FileFormat::Pdf,
                mime_type: "application/pdf",
                derived_from_file_id: None,
                conversion_quality: None,
                created_by: None,
            },
            2,
        )
    });
    let results = futures_util::future::join_all(creates).await;
    assert_eq!(
        results.iter().filter(|r| r.is_ok()).count(),
        2,
        "{results:?}"
    );
    assert!(results.iter().all(|r| matches!(
        r,
        Ok(_) | Err(lied::domain::file::FileError::TooManyFiles { limit: 2 })
    )));
}

// --- #99: guests read their assigned parts through /v1 ---

/// A user with no membership anywhere, and a bearer token for them.
async fn seed_guest(state: &AppState, username: &str) -> (Uuid, String) {
    let uid = Uuid::now_v7();
    user::create(
        &state.db,
        uid,
        &user::slugify(username),
        username,
        None,
        None,
        username,
        false,
        None,
    )
    .await
    .expect("guest user");
    let (token, _) = state.jwt_keyring.mint(uid, None).expect("token");
    (uid, token)
}

/// A program collection holding `arr_id` as its only piece: (collection, item).
async fn seed_program_item(state: &AppState, org_id: Uuid, arr_id: Uuid) -> (Uuid, Uuid) {
    let collection_id = Uuid::now_v7();
    lied::domain::collection::create(
        &state.db,
        collection_id,
        org_id,
        "Spring concert",
        &format!("spring-{collection_id}"),
        lied::domain::collection::CollectionType::Program,
        3,
        None,
    )
    .await
    .expect("collection");
    let item = lied::domain::collection_item::create(
        &state.db,
        Uuid::now_v7(),
        collection_id,
        arr_id,
        lied::domain::collection_item::Placement {
            position: None,
            label: None,
        },
        None,
    )
    .await
    .expect("item");
    (collection_id, item.id)
}

async fn assign(state: &AppState, item_id: Uuid, voice_id: Uuid, user_id: Uuid) -> Uuid {
    lied::domain::part_assignment::assign(
        &state.db,
        Uuid::now_v7(),
        item_id,
        voice_id,
        user_id,
        None,
    )
    .await
    .expect("assignment")
    .id
}

/// Upload a PDF as `token` to `uri` (a `…/files` collection) and return its id.
async fn upload_pdf(ctx: &Ctx, token: &str, uri: &str, bytes: &[u8]) -> Uuid {
    let up = ctx
        .app
        .clone()
        .oneshot(multipart_upload(
            uri,
            token,
            "part.pdf",
            "application/pdf",
            bytes,
        ))
        .await
        .unwrap();
    assert_eq!(up.status(), axum::http::StatusCode::CREATED, "{uri}");
    Uuid::parse_str(body_json(up).await["id"].as_str().unwrap()).unwrap()
}

async fn status_of(ctx: &Ctx, request: axum::http::Request<axum::body::Body>) -> u16 {
    ctx.app
        .clone()
        .oneshot(request)
        .await
        .unwrap()
        .status()
        .as_u16()
}

fn json_request(
    method: &str,
    uri: &str,
    token: &str,
    body: serde_json::Value,
) -> axum::http::Request<axum::body::Body> {
    axum::http::Request::builder()
        .method(method)
        .uri(uri)
        .header(axum::http::header::AUTHORIZATION, format!("Bearer {token}"))
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .header(axum::http::header::IF_MATCH, "\"0\"")
        .body(axum::body::Body::from(body.to_string()))
        .unwrap()
}

/// The guest's statuses for the arrangement, the voice and the file.
async fn guest_reads(ctx: &Ctx, token: &str, uris: &[&str]) -> Vec<u16> {
    let mut statuses = Vec::new();
    for uri in uris {
        statuses.push(status_of(ctx, get_request(uri, token)).await);
    }
    statuses
}

/// A guest (a part assignment, no membership) reads exactly what the
/// assignment grants over `/v1`: the arrangement's summary, the assigned
/// voice, its files (with `Range`). Everything else is 403, existing or not,
/// so the org's other repertoire stays hidden; nothing can be written.
#[tokio::test]
async fn a_guest_reads_only_the_assigned_part_through_v1() {
    let ctx = Ctx::new(200 * 1024 * 1024).await;
    let (org_id, arch) = seed_org_archivist(&ctx.state, "Stadtkapelle", "arch").await;
    let arr_id = seed_arrangement(&ctx.state, org_id, "Radetzky March").await;
    sqlx::query(
        "UPDATE arrangement SET publisher = 'Edition X', license_notes = 'two copies',
         arranger = 'A. Arranger' WHERE id = $1",
    )
    .bind(arr_id)
    .execute(&ctx.pool)
    .await
    .unwrap();
    let flute = seed_voice(&ctx.state, arr_id, "Flute 1").await;
    let oboe = seed_voice(&ctx.state, arr_id, "Oboe 1").await;
    let other_arr = seed_arrangement(&ctx.state, org_id, "Florentiner").await;
    let base = format!("/v1/orgs/{org_id}/arrangements/{arr_id}");
    let score_file = upload_pdf(&ctx, &arch, &format!("{base}/files"), PDF).await;
    let flute_file = upload_pdf(&ctx, &arch, &format!("{base}/voices/{flute}/files"), PDF).await;
    let oboe_file = upload_pdf(&ctx, &arch, &format!("{base}/voices/{oboe}/files"), PDF).await;

    let (_collection, item) = seed_program_item(&ctx.state, org_id, arr_id).await;
    let (guest_id, guest) = seed_guest(&ctx.state, "anna").await;
    assign(&ctx.state, item, flute, guest_id).await;

    // The arrangement's summary: musical fields as stored, licensing nulled.
    let response = ctx
        .app
        .clone()
        .oneshot(get_request(&base, &guest))
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    assert!(response.headers().get(axum::http::header::ETAG).is_some());
    let summary = body_json(response).await;
    assert_eq!(summary["title"], "Radetzky March");
    assert_eq!(summary["arranger"], "A. Arranger");
    assert!(summary["publisher"].is_null(), "{summary}");
    assert!(summary["licenseNotes"].is_null(), "{summary}");
    // A member still sees everything.
    let full = body_json(
        ctx.app
            .clone()
            .oneshot(get_request(&base, &arch))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(full["publisher"], "Edition X");

    // The assigned voice and its files, Range included.
    assert_eq!(
        status_of(&ctx, get_request(&format!("{base}/voices/{flute}"), &guest)).await,
        200
    );
    let list = body_json(
        ctx.app
            .clone()
            .oneshot(get_request(&format!("{base}/voices/{flute}/files"), &guest))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(list["total"], 1, "{list}");
    let file_uri = format!("{base}/voices/{flute}/files/{flute_file}");
    let whole = ctx
        .app
        .clone()
        .oneshot(get_request(&file_uri, &guest))
        .await
        .unwrap();
    assert_eq!(whole.status(), axum::http::StatusCode::OK);
    assert_eq!(body_bytes(whole).await, PDF);
    let mut ranged = get_request(&file_uri, &guest);
    ranged.headers_mut().insert(
        axum::http::header::RANGE,
        axum::http::HeaderValue::from_static("bytes=0-3"),
    );
    let partial = ctx.app.clone().oneshot(ranged).await.unwrap();
    assert_eq!(partial.status(), axum::http::StatusCode::PARTIAL_CONTENT);
    assert_eq!(body_bytes(partial).await, b"%PDF");

    // Nothing else: other voice, the score, lists, other pieces, made-up ids.
    let unknown = Uuid::now_v7();
    for uri in [
        format!("{base}/voices/{oboe}"),
        format!("{base}/voices/{oboe}/files"),
        format!("{base}/voices/{oboe}/files/{oboe_file}"),
        format!("{base}/files"),
        format!("{base}/files/{score_file}"),
        format!("{base}/voices"),
        format!("/v1/orgs/{org_id}/arrangements"),
        format!("/v1/orgs/{org_id}/arrangements/{other_arr}"),
        format!("/v1/orgs/{org_id}/arrangements/{unknown}"),
        format!("{base}/voices/{unknown}"),
        format!("/v1/orgs/{org_id}/arrangements/{other_arr}/voices/{flute}"),
        format!("/v1/orgs/{org_id}/members"),
        format!("/v1/orgs/{org_id}/collections"),
    ] {
        assert_eq!(
            status_of(&ctx, get_request(&uri, &guest)).await,
            403,
            "{uri}"
        );
    }

    // And no writes.
    assert_eq!(
        status_of(
            &ctx,
            json_request("PATCH", &base, &guest, serde_json::json!({ "title": "x" }))
        )
        .await,
        403
    );
    assert_eq!(
        status_of(
            &ctx,
            json_request(
                "PATCH",
                &format!("{base}/voices/{flute}"),
                &guest,
                serde_json::json!({ "name": "x" })
            )
        )
        .await,
        403
    );
    assert_eq!(
        status_of(
            &ctx,
            multipart_upload(
                &format!("{base}/voices/{flute}/files"),
                &guest,
                "mine.pdf",
                "application/pdf",
                PDF
            )
        )
        .await,
        403
    );
}

/// The access lasts exactly as long as a live assignment: deleting the
/// assignment, removing the piece from the collection, or deleting the
/// collection ends it.
#[tokio::test]
async fn a_guests_access_ends_with_the_assignment_or_its_collection() {
    let ctx = Ctx::new(200 * 1024 * 1024).await;
    let (org_id, arch) = seed_org_archivist(&ctx.state, "Stadtkapelle", "arch").await;
    let arr_id = seed_arrangement(&ctx.state, org_id, "Radetzky March").await;
    let flute = seed_voice(&ctx.state, arr_id, "Flute 1").await;
    let base = format!("/v1/orgs/{org_id}/arrangements/{arr_id}");
    let file = upload_pdf(&ctx, &arch, &format!("{base}/voices/{flute}/files"), PDF).await;
    let (guest_id, guest) = seed_guest(&ctx.state, "anna").await;
    let voice_uri = format!("{base}/voices/{flute}");
    let file_uri = format!("{voice_uri}/files/{file}");
    let uris = [base.as_str(), voice_uri.as_str(), file_uri.as_str()];

    // 1. Deleting the assignment.
    let (collection, item) = seed_program_item(&ctx.state, org_id, arr_id).await;
    let assignment = assign(&ctx.state, item, flute, guest_id).await;
    assert_eq!(guest_reads(&ctx, &guest, &uris).await, [200, 200, 200]);
    assert!(
        lied::domain::part_assignment::delete(&ctx.state.db, assignment, None)
            .await
            .unwrap()
    );
    assert_eq!(guest_reads(&ctx, &guest, &uris).await, [403, 403, 403]);

    // 2. Removing the piece from the collection.
    assign(&ctx.state, item, flute, guest_id).await;
    assert_eq!(guest_reads(&ctx, &guest, &uris).await, [200, 200, 200]);
    assert!(
        lied::domain::collection_item::remove(&ctx.state.db, collection, item, None)
            .await
            .unwrap()
    );
    assert_eq!(guest_reads(&ctx, &guest, &uris).await, [403, 403, 403]);

    // 3. Deleting the collection.
    let (collection, item) = seed_program_item(&ctx.state, org_id, arr_id).await;
    assign(&ctx.state, item, flute, guest_id).await;
    assert_eq!(guest_reads(&ctx, &guest, &uris).await, [200, 200, 200]);
    assert!(
        lied::domain::collection::soft_delete(&ctx.state.db, collection, None)
            .await
            .unwrap()
    );
    assert_eq!(guest_reads(&ctx, &guest, &uris).await, [403, 403, 403]);
}

// --- #98: GET /v1/me/parts ---

async fn my_parts(ctx: &Ctx, token: &str, query: &str) -> (u16, serde_json::Value) {
    let response = ctx
        .app
        .clone()
        .oneshot(get_request(&format!("/v1/me/parts{query}"), token))
        .await
        .unwrap();
    let status = response.status().as_u16();
    (status, body_json(response).await)
}

/// The caller's parts across every ensemble, their own and those they play
/// in as a guest; filtered and sorted by the allowlist; only live ones; and
/// every listed part opens through the voice endpoint.
#[tokio::test]
async fn my_parts_list_every_live_part_across_ensembles() {
    let ctx = Ctx::new(200 * 1024 * 1024).await;
    let (home, _) = seed_org_archivist(&ctx.state, "Stadtkapelle", "arch").await;
    let (away, _) = seed_org_archivist(&ctx.state, "Abendchor", "arch2").await;
    let (anna, token) = seed_guest(&ctx.state, "anna").await;
    let (bob, _) = seed_guest(&ctx.state, "bob").await;
    // Anna is a musician at home, and a guest in the other ensemble.
    membership::create(
        &ctx.state.db,
        Uuid::now_v7(),
        anna,
        home,
        membership::MembershipFields {
            role: membership::Role::Musician,
            instrument_ids: &[],
            is_principal: false,
            principal_instrument_ids: &[],
        },
        None,
    )
    .await
    .expect("membership");

    let radetzky = seed_arrangement(&ctx.state, home, "Radetzky March").await;
    let flute = seed_voice(&ctx.state, radetzky, "Flute 1").await;
    let (_home_collection, home_item) = seed_program_item(&ctx.state, home, radetzky).await;
    assign(&ctx.state, home_item, flute, anna).await;
    assign(&ctx.state, home_item, flute, bob).await; // not Anna's

    let florentiner = seed_arrangement(&ctx.state, away, "Florentiner").await;
    let clarinet = seed_voice(&ctx.state, florentiner, "Clarinet 1").await;
    let oboe = seed_voice(&ctx.state, florentiner, "Oboe 1").await;
    let (_concert, concert_item) = seed_program_item(&ctx.state, away, florentiner).await;
    let concert_part = assign(&ctx.state, concert_item, clarinet, anna).await;
    let (festival, festival_item) = seed_program_item(&ctx.state, away, florentiner).await;
    assign(&ctx.state, festival_item, oboe, anna).await;

    // Everything, in the default order: by organization name.
    let (status, page) = my_parts(&ctx, &token, "").await;
    assert_eq!(status, 200, "{page}");
    assert_eq!(page["total"], 3, "{page}");
    let orgs: Vec<&str> = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["organization"]["name"].as_str().unwrap())
        .collect();
    assert_eq!(orgs, ["Abendchor", "Abendchor", "Stadtkapelle"]);
    let home_row = &page["items"][2];
    assert_eq!(home_row["organization"]["slug"], "stadtkapelle");
    assert_eq!(home_row["collection"]["type"], "program");
    assert_eq!(home_row["item"]["label"], "1");
    assert_eq!(home_row["item"]["position"], 1);
    assert_eq!(home_row["arrangement"]["title"], "Radetzky March");
    assert_eq!(home_row["voice"]["id"], flute.to_string());
    assert_eq!(
        home_row["voice"]["instrumentIds"].as_array().unwrap().len(),
        1
    );
    assert!(home_row["acknowledgedAt"].is_null());

    // Every listed part opens through the voice endpoint, guest parts too.
    for part in page["items"].as_array().unwrap() {
        let uri = format!(
            "/v1/orgs/{}/arrangements/{}/voices/{}",
            part["organization"]["id"].as_str().unwrap(),
            part["arrangement"]["id"].as_str().unwrap(),
            part["voice"]["id"].as_str().unwrap()
        );
        assert_eq!(
            status_of(&ctx, get_request(&uri, &token)).await,
            200,
            "{uri}"
        );
    }

    // Filters.
    let (_, only_home) = my_parts(&ctx, &token, &format!("?filter[organizationId]={home}")).await;
    assert_eq!(only_home["total"], 1, "{only_home}");
    let (_, only_festival) =
        my_parts(&ctx, &token, &format!("?filter[collectionId]={festival}")).await;
    assert_eq!(only_festival["total"], 1);
    assert_eq!(only_festival["items"][0]["voice"]["id"], oboe.to_string());
    lied::domain::part_assignment::update_state(
        &ctx.state.db,
        concert_part,
        None,
        lied::domain::Change::Keep,
        lied::domain::Change::Set(Some(chrono::Utc::now())),
    )
    .await
    .unwrap()
    .expect("acknowledged");
    let (_, acknowledged) = my_parts(&ctx, &token, "?filter[acknowledged]=true").await;
    assert_eq!(acknowledged["total"], 1);
    assert_eq!(
        acknowledged["items"][0]["voice"]["id"],
        clarinet.to_string()
    );
    let (_, open) = my_parts(&ctx, &token, "?filter[acknowledged]=false").await;
    assert_eq!(open["total"], 2);
    let (status, body) = my_parts(&ctx, &token, "?filter[acknowledged]=yes").await;
    assert_eq!(status, 400);
    assert!(
        body["errors"].get("filter[acknowledged]").is_some(),
        "{body}"
    );
    let (status, _) = my_parts(&ctx, &token, "?filter[bogus]=1").await;
    assert_eq!(status, 400);

    // Sort and paginate.
    let (status, by_ack) = my_parts(&ctx, &token, "?sort=acknowledgedAt:desc").await;
    assert_eq!(status, 200);
    // Unset times sort last in either direction.
    assert_eq!(by_ack["items"][0]["voice"]["id"], clarinet.to_string());
    let (_, by_ack_asc) = my_parts(&ctx, &token, "?sort=acknowledgedAt").await;
    assert_eq!(by_ack_asc["items"][0]["voice"]["id"], clarinet.to_string());
    let (status, _) = my_parts(&ctx, &token, "?sort=title").await;
    assert_eq!(status, 400);
    let (_, first) = my_parts(&ctx, &token, "?limit=1").await;
    assert_eq!(first["items"].as_array().unwrap().len(), 1);
    assert_eq!(first["total"], 3);

    // A deleted collection takes its parts with it.
    assert!(
        lied::domain::collection::soft_delete(&ctx.state.db, festival, None)
            .await
            .unwrap()
    );
    let (_, after) = my_parts(&ctx, &token, "").await;
    assert_eq!(after["total"], 2, "{after}");
    let rows = after["items"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{after}");
    assert!(
        rows.iter()
            .all(|p| p["collection"]["id"] != festival.to_string()),
        "{after}"
    );

    // Without credentials: 401.
    let anonymous = axum::http::Request::builder()
        .uri("/v1/me/parts")
        .body(axum::body::Body::empty())
        .unwrap();
    assert_eq!(status_of(&ctx, anonymous).await, 401);
}

/// An arrangement with one voice in a program, played by `anna`.
struct PartWithFiles {
    archivist: String,
    anna: String,
    org: Uuid,
    arrangement: Uuid,
    voice: Uuid,
    /// The voice's `…/files`.
    files: String,
}

async fn seed_part_with_files(ctx: &Ctx) -> PartWithFiles {
    let (org, archivist) = seed_org_archivist(&ctx.state, "Stadtkapelle", "arch").await;
    let (anna_id, anna) = seed_guest(&ctx.state, "anna").await;
    let arrangement = seed_arrangement(&ctx.state, org, "Bolero").await;
    let voice = seed_voice(&ctx.state, arrangement, "Flute 1").await;
    let (_, item) = seed_program_item(&ctx.state, org, arrangement).await;
    assign(&ctx.state, item, voice, anna_id).await;
    PartWithFiles {
        archivist,
        anna,
        org,
        arrangement,
        voice,
        files: format!("/v1/orgs/{org}/arrangements/{arrangement}/voices/{voice}/files"),
    }
}

/// #146: one list says what to fetch. A replaced file is another id, a
/// deleted one is gone, and every listed file downloads with the size given.
#[tokio::test]
async fn my_parts_carry_their_files() {
    let ctx = Ctx::new(200 * 1024 * 1024).await;
    let p = seed_part_with_files(&ctx).await;
    let (_, page) = my_parts(&ctx, &p.anna, "").await;
    assert_eq!(page["items"][0]["files"], serde_json::json!([]), "{page}");

    let first = upload_pdf(&ctx, &p.archivist, &p.files, b"%PDF first").await;
    // The full score is not the player's.
    let score = format!("/v1/orgs/{}/arrangements/{}/files", p.org, p.arrangement);
    upload_pdf(&ctx, &p.archivist, &score, b"%PDF score").await;
    let (_, page) = my_parts(&ctx, &p.anna, "").await;
    assert_eq!(
        page["items"][0]["files"],
        serde_json::json!([{
            "id": first, "name": "part", "format": "pdf",
            "mimeType": "application/pdf", "size": 10,
        }])
    );

    let second = replace_pdf(
        &ctx,
        &p.archivist,
        &format!("{}/{first}", p.files),
        b"%PDF second, longer",
    )
    .await;
    let (_, page) = my_parts(&ctx, &p.anna, "").await;
    let files = page["items"][0]["files"].as_array().unwrap();
    assert_eq!(files.len(), 1, "{page}");
    assert_eq!(files[0]["id"], second.to_string());
    let bytes = content(&ctx, &p.anna, &format!("{}/{second}", p.files)).await;
    assert_eq!(files[0]["size"], bytes.len());

    lied::domain::file::soft_delete(&ctx.pool, second)
        .await
        .unwrap();
    let (_, page) = my_parts(&ctx, &p.anna, "").await;
    assert_eq!(page["items"][0]["files"], serde_json::json!([]), "{page}");
}

/// The files of Anna's only part.
async fn my_files(ctx: &Ctx, anna: &str) -> Vec<serde_json::Value> {
    let (_, page) = my_parts(ctx, anna, "").await;
    page["items"][0]["files"].as_array().unwrap().clone()
}

/// One pass of the background check, over everything.
async fn measure_all(ctx: &Ctx) {
    let next = lied::file_service::measure_files(&ctx.state, Uuid::nil()).await;
    assert!(next.is_nil(), "the pass went through");
}

/// #146: while a replacement uploads, its row is live but the object is still
/// the old file's. No size says so, and the background check does not take the
/// old content for the new.
#[tokio::test]
async fn a_file_that_is_still_uploading_has_no_size() {
    let ctx = versioned(50).await;
    let p = seed_part_with_files(&ctx).await;
    let first = upload_pdf(&ctx, &p.archivist, &p.files, b"%PDF first").await;
    let old = lied::domain::file::find_by_id(&ctx.pool, first)
        .await
        .unwrap()
        .unwrap();
    let (go, wait) = tokio::sync::oneshot::channel();
    let slow = lied::file_service::store_replacement(
        &ctx.state,
        &old,
        "application/pdf",
        None,
        HeldBack(Some(wait), Some(b"%PDF slow")),
    );
    let during = async {
        while my_files(&ctx, &p.anna).await[0]["id"] == first.to_string() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        measure_all(&ctx).await;
        let file = my_files(&ctx, &p.anna).await.remove(0);
        assert!(file["size"].is_null(), "{file}");
        go.send(()).unwrap();
    };
    let (stored, ()) = tokio::join!(slow, during);
    stored.expect("stored");
    assert_eq!(my_files(&ctx, &p.anna).await[0]["size"], 9);
}

/// #146: the background check gives a size to files that have none: stored
/// before sizes or even versions were recorded, or cut off before recording.
/// Not to one whose content never arrived, whether nothing is stored under its
/// name or still the replaced file.
#[tokio::test]
async fn files_without_a_size_are_measured_in_the_background() {
    let ctx = versioned(50).await;
    let p = seed_part_with_files(&ctx).await;
    let new = |name: &'static str| lied::domain::file::NewFile {
        arrangement_id: p.arrangement,
        voice_id: Some(p.voice),
        name,
        format: lied::domain::file::FileFormat::Pdf,
        mime_type: "application/pdf",
        derived_from_file_id: None,
        conversion_quality: None,
        created_by: None,
    };
    let id = upload_pdf(&ctx, &p.archivist, &p.files, b"%PDF first").await;
    lied::domain::file::create(&ctx.pool, Uuid::now_v7(), new("lost"), 50)
        .await
        .expect("row without content");
    let sizes = || async {
        let files = my_files(&ctx, &p.anna).await;
        files.iter().map(|f| f["size"].clone()).collect::<Vec<_>>()
    };
    for forget in [
        "UPDATE file SET size = NULL",
        "UPDATE file SET size = NULL, storage_version_id = NULL",
    ] {
        sqlx::query(forget).execute(&ctx.pool).await.unwrap();
        measure_all(&ctx).await;
        // "lost" comes before "part".
        assert_eq!(sizes().await, [serde_json::Value::Null, 10.into()]);
    }

    // In a deleted voice there is nothing to measure; once it is back, there is.
    sqlx::query("UPDATE file SET size = NULL")
        .execute(&ctx.pool)
        .await
        .unwrap();
    for (sql, expected) in [
        ("UPDATE voice SET deleted_at = now()", None),
        ("UPDATE voice SET deleted_at = NULL", Some(10_i64)),
    ] {
        sqlx::query(sql).execute(&ctx.pool).await.unwrap();
        measure_all(&ctx).await;
        let size: Option<i64> = sqlx::query_scalar("SELECT size FROM file WHERE id = $1")
            .bind(id)
            .fetch_one(&ctx.pool)
            .await
            .unwrap();
        assert_eq!(size, expected, "{sql}");
    }

    // A replacement cut off before its bytes landed: the object is the old one's.
    lied::domain::file::replace(&ctx.pool, id, Uuid::now_v7(), new("part"))
        .await
        .expect("replaced row");
    measure_all(&ctx).await;
    let nothing = [serde_json::Value::Null, serde_json::Value::Null];
    assert_eq!(sizes().await, nothing);
}

/// #146: some WebDAV clients create an empty file and send the content after.
/// The empty one is not offered as the new part.
#[tokio::test]
async fn an_empty_file_has_no_size() {
    let ctx = versioned(50).await;
    let p = seed_part_with_files(&ctx).await;
    let id = upload_pdf(&ctx, &p.archivist, &p.files, b"").await;
    measure_all(&ctx).await;
    let file = my_files(&ctx, &p.anna).await.remove(0);
    assert!(file["size"].is_null(), "{file}");
    replace_pdf(&ctx, &p.archivist, &format!("{}/{id}", p.files), b"%PDF").await;
    assert_eq!(my_files(&ctx, &p.anna).await[0]["size"], 4);
}

/// #146: the revision is the whole list's: the same on every page and on every
/// read until something in the list changes.
#[tokio::test]
async fn the_revision_changes_with_anything_in_the_list() {
    let ctx = Ctx::new(200 * 1024 * 1024).await;
    let p = seed_part_with_files(&ctx).await;
    let revision = |query: &'static str| {
        let (ctx, anna) = (&ctx, &p.anna);
        async move {
            let (status, page) = my_parts(ctx, anna, query).await;
            assert_eq!(status, 200, "{page}");
            page["revision"].as_str().unwrap().to_string()
        }
    };
    let mut seen = vec![revision("").await];
    assert_eq!(seen[0], revision("").await);
    assert_eq!(seen[0], revision("?limit=1&offset=1").await, "every page");
    assert_eq!(seen[0], revision("?sort=position:desc").await);

    let file = upload_pdf(&ctx, &p.archivist, &p.files, b"%PDF first").await;
    seen.push(revision("").await);
    replace_pdf(
        &ctx,
        &p.archivist,
        &format!("{}/{file}", p.files),
        b"%PDF other",
    )
    .await;
    seen.push(revision("").await);
    for change in [
        "UPDATE collection_item SET label = '7a'",
        "UPDATE arrangement SET title = 'Boléro'",
        "UPDATE organization SET accent_color = '#112233'",
        "UPDATE part_assignment SET acknowledged_at = now()",
        "UPDATE voice SET deleted_at = now()",
    ] {
        sqlx::query(change).execute(&ctx.pool).await.unwrap();
        seen.push(revision("").await);
    }
    let distinct: std::collections::HashSet<_> = seen.iter().collect();
    assert_eq!(distinct.len(), seen.len(), "{seen:?}");
}

// --- #119: what a musician reads, and the owner's archive setting ---

/// A member of `org_id` with `role`, and a bearer token for them.
async fn seed_member(
    state: &AppState,
    org_id: Uuid,
    username: &str,
    role: membership::Role,
) -> (Uuid, String) {
    let (uid, token) = seed_guest(state, username).await;
    membership::create(
        &state.db,
        Uuid::now_v7(),
        uid,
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
    .expect("membership");
    (uid, token)
}

/// `PATCH /v1/orgs/{orgId}` as `token` with the org's current ETag.
async fn patch_org(ctx: &Ctx, token: &str, org_id: Uuid, body: serde_json::Value) -> u16 {
    let org = organization::find_by_id(&ctx.state.db, org_id)
        .await
        .unwrap()
        .unwrap();
    let mut request = json_request("PATCH", &format!("/v1/orgs/{org_id}"), token, body);
    request.headers_mut().insert(
        axum::http::header::IF_MATCH,
        axum::http::HeaderValue::from_str(&lied::listing::etag_for(org.updated_at)).unwrap(),
    );
    status_of(ctx, request).await
}

async fn get_json(ctx: &Ctx, uri: &str, token: &str) -> (u16, serde_json::Value) {
    let response = ctx
        .app
        .clone()
        .oneshot(get_request(uri, token))
        .await
        .unwrap();
    let status = response.status().as_u16();
    let bytes = body_bytes(response).await;
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
    )
}

fn total(page: &serde_json::Value) -> i64 {
    page["total"].as_i64().unwrap_or(-1)
}

/// A musician reads only their assigned parts over `/v1`, like a guest and
/// like WebDAV: the arrangement list (and every facet) is limited to pieces
/// they play, the voice list to their voices, and the score and other voices
/// are 403. Once the owner opens the archive, they read everything, still
/// without the licensing fields and still without any write. Staff never
/// change, and a guest is never widened by the setting.
#[tokio::test]
async fn a_musician_reads_assigned_parts_unless_the_owner_opens_the_archive() {
    let ctx = Ctx::new(200 * 1024 * 1024).await;
    let (org_id, arch) = seed_org_archivist(&ctx.state, "Stadtkapelle", "arch").await;
    let (_, owner) = seed_member(&ctx.state, org_id, "olga", membership::Role::Owner).await;
    let (anna_id, anna) = seed_member(&ctx.state, org_id, "anna", membership::Role::Musician).await;
    let (guest_id, guest) = seed_guest(&ctx.state, "gus").await;

    let radetzky = seed_arrangement(&ctx.state, org_id, "Radetzky March").await;
    let florentiner = seed_arrangement(&ctx.state, org_id, "Florentiner").await;
    sqlx::query("UPDATE arrangement SET publisher = 'Edition X'")
        .execute(&ctx.pool)
        .await
        .unwrap();
    let flute = seed_voice(&ctx.state, radetzky, "Flute 1").await;
    let oboe = seed_voice(&ctx.state, radetzky, "Oboe 1").await;
    let clarinet = seed_voice(&ctx.state, florentiner, "Clarinet 1").await;
    let marsch =
        lied::domain::tag::create(&ctx.state.db, Uuid::now_v7(), org_id, "Marsch", None, None)
            .await
            .unwrap();
    for arr in [radetzky, florentiner] {
        lied::domain::tag::attach(&ctx.state.db, Uuid::now_v7(), arr, marsch.id)
            .await
            .unwrap();
    }

    let r = format!("/v1/orgs/{org_id}/arrangements/{radetzky}");
    let f = format!("/v1/orgs/{org_id}/arrangements/{florentiner}");
    let score = upload_pdf(&ctx, &arch, &format!("{r}/files"), PDF).await;
    upload_pdf(&ctx, &arch, &format!("{r}/voices/{flute}/files"), PDF).await;
    let oboe_file = upload_pdf(&ctx, &arch, &format!("{r}/voices/{oboe}/files"), PDF).await;
    let clarinet_file = upload_pdf(&ctx, &arch, &format!("{f}/voices/{clarinet}/files"), PDF).await;

    let (_c, item) = seed_program_item(&ctx.state, org_id, radetzky).await;
    assign(&ctx.state, item, flute, anna_id).await;
    assign(&ctx.state, item, flute, guest_id).await;

    let list = format!("/v1/orgs/{org_id}/arrangements");

    // ── archive closed (the default) ──
    let (status, page) = get_json(&ctx, &list, &anna).await;
    assert_eq!(status, 200, "{page}");
    assert_eq!(total(&page), 1, "{page}");
    assert_eq!(page["items"][0]["id"], radetzky.to_string());
    assert!(page["items"][0]["publisher"].is_null(), "{page}");
    // Facets apply within the musician's set, never beyond it.
    let tag_filter = format!("{list}?filter[tag]={}", marsch.id);
    let (_, tagged) = get_json(&ctx, &tag_filter, &anna).await;
    assert_eq!(total(&tagged), 1, "{tagged}");
    let (_, searched) = get_json(&ctx, &format!("{list}?q=Florentiner"), &anna).await;
    assert_eq!(total(&searched), 0, "{searched}");
    let (_, searched) = get_json(&ctx, &format!("{list}?q=Radetzky"), &anna).await;
    assert_eq!(total(&searched), 1, "{searched}");
    // The listed arrangement opens, as a summary.
    let (status, summary) = get_json(&ctx, &r, &anna).await;
    assert_eq!(status, 200);
    assert!(summary["publisher"].is_null(), "{summary}");
    // Only their own voice is listed.
    let (status, voices) = get_json(&ctx, &format!("{r}/voices"), &anna).await;
    assert_eq!(status, 200, "{voices}");
    assert_eq!(total(&voices), 1, "{voices}");
    assert_eq!(voices["items"][0]["id"], flute.to_string());
    for uri in [
        format!("{r}/voices/{flute}"),
        format!("{r}/voices/{flute}/files"),
        format!("{r}/tags"),
    ] {
        assert_eq!(
            status_of(&ctx, get_request(&uri, &anna)).await,
            200,
            "{uri}"
        );
    }
    let closed = [
        format!("{r}/voices/{oboe}"),
        format!("{r}/voices/{oboe}/files"),
        format!("{r}/voices/{oboe}/files/{oboe_file}"),
        format!("{r}/files"),
        format!("{r}/files/{score}"),
        f.clone(),
        format!("{f}/voices"),
        format!("{f}/tags"),
        format!("{f}/voices/{clarinet}"),
        format!("{f}/voices/{clarinet}/files/{clarinet_file}"),
    ];
    for uri in &closed {
        assert_eq!(status_of(&ctx, get_request(uri, &anna)).await, 403, "{uri}");
    }
    let unknown = format!("/v1/orgs/{org_id}/arrangements/{}", Uuid::now_v7());
    assert_eq!(status_of(&ctx, get_request(&unknown, &anna)).await, 403);

    // Staff are unchanged: every arrangement, the licensing fields.
    let (_, staff_page) = get_json(&ctx, &list, &arch).await;
    assert_eq!(total(&staff_page), 2, "{staff_page}");
    assert_eq!(staff_page["items"][0]["publisher"], "Edition X");
    let (_, staff_voices) = get_json(&ctx, &format!("{r}/voices"), &arch).await;
    assert_eq!(total(&staff_voices), 2);

    // ── the owner opens the archive ──
    let open = serde_json::json!({ "musiciansReadArchive": true });
    assert_eq!(patch_org(&ctx, &owner, org_id, open).await, 200);
    let (_, org) = get_json(&ctx, &format!("/v1/orgs/{org_id}"), &anna).await;
    assert_eq!(org["musiciansReadArchive"], true, "{org}");

    let (_, page) = get_json(&ctx, &list, &anna).await;
    assert_eq!(total(&page), 2, "{page}");
    assert!(
        page["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|a| a["publisher"].is_null()),
        "{page}"
    );
    let (_, tagged) = get_json(&ctx, &tag_filter, &anna).await;
    assert_eq!(total(&tagged), 2, "{tagged}");
    let (_, voices) = get_json(&ctx, &format!("{r}/voices"), &anna).await;
    assert_eq!(total(&voices), 2, "{voices}");
    for uri in &closed {
        assert_eq!(status_of(&ctx, get_request(uri, &anna)).await, 200, "{uri}");
    }
    let (_, summary) = get_json(&ctx, &f, &anna).await;
    assert!(summary["publisher"].is_null(), "{summary}");
    // A made-up id is still not a way to probe.
    assert_eq!(status_of(&ctx, get_request(&unknown, &anna)).await, 404);

    // Still read-only.
    let rename = json_request("PATCH", &f, &anna, serde_json::json!({ "title": "x" }));
    assert_eq!(status_of(&ctx, rename).await, 403);
    for uri in [format!("{r}/files"), format!("{r}/voices/{oboe}/files")] {
        let upload = multipart_upload(&uri, &anna, "mine.pdf", "application/pdf", PDF);
        assert_eq!(status_of(&ctx, upload).await, 403, "{uri}");
    }
    let delete = json_request(
        "DELETE",
        &format!("{r}/voices/{oboe}/files/{oboe_file}"),
        &anna,
        serde_json::json!({}),
    );
    assert_eq!(status_of(&ctx, delete).await, 403);

    // A guest is never widened: their part, nothing else, no lists.
    assert_eq!(
        status_of(&ctx, get_request(&format!("{r}/voices/{flute}"), &guest)).await,
        200
    );
    for uri in [
        list.clone(),
        format!("{r}/voices"),
        format!("{r}/voices/{oboe}"),
        format!("{r}/files"),
        format!("{r}/files/{score}"),
        f.clone(),
    ] {
        assert_eq!(
            status_of(&ctx, get_request(&uri, &guest)).await,
            403,
            "{uri}"
        );
    }

    // Staff are unchanged here too.
    let (_, staff_page) = get_json(&ctx, &list, &arch).await;
    assert_eq!(total(&staff_page), 2);
    assert_eq!(staff_page["items"][0]["publisher"], "Edition X");

    // Closing it again restricts the musician again.
    let close = serde_json::json!({ "musiciansReadArchive": false });
    assert_eq!(patch_org(&ctx, &owner, org_id, close).await, 200);
    let (_, page) = get_json(&ctx, &list, &anna).await;
    assert_eq!(total(&page), 1, "{page}");
    assert_eq!(status_of(&ctx, get_request(&f, &anna)).await, 403);
}

/// #168: the owner chooses the app's color, and it reaches the player's device
/// with the parts, which is all a device can read.
#[tokio::test]
async fn the_owners_color_reaches_the_players() {
    let ctx = Ctx::new(200 * 1024 * 1024).await;
    let p = seed_part_with_files(&ctx).await;
    let (_, owner) = seed_member(&ctx.state, p.org, "olga", membership::Role::Owner).await;
    let color = |value: serde_json::Value| serde_json::json!({ "accentColor": value });
    let (_, page) = my_parts(&ctx, &p.anna, "").await;
    assert_eq!(
        page["items"][0]["organization"]["accentColor"],
        serde_json::Value::Null,
        "none at first: {page}"
    );

    for wrong in ["red", "#12345", "#12345g", ""] {
        assert_eq!(
            patch_org(&ctx, &owner, p.org, color(wrong.into())).await,
            400,
            "{wrong}"
        );
    }
    let blue = color("#1A5FB4".into());
    assert_eq!(
        patch_org(&ctx, &p.archivist, p.org, blue.clone()).await,
        403
    );
    assert_eq!(patch_org(&ctx, &owner, p.org, blue).await, 200);
    let (_, page) = my_parts(&ctx, &p.anna, "").await;
    assert_eq!(page["items"][0]["organization"]["accentColor"], "#1a5fb4");

    // Another setting leaves it alone, and only what changed is audited.
    let open = serde_json::json!({ "musiciansReadArchive": true });
    assert_eq!(patch_org(&ctx, &owner, p.org, open).await, 200);
    let (_, org) = get_json(&ctx, &format!("/v1/orgs/{}", p.org), &owner).await;
    assert_eq!(org["accentColor"], "#1a5fb4", "{org}");
    let details: serde_json::Value = sqlx::query_scalar(
        "SELECT payload FROM audit_log WHERE action = 'organization.settings_change'
         ORDER BY id DESC LIMIT 1",
    )
    .fetch_one(&ctx.pool)
    .await
    .unwrap();
    assert_eq!(
        details["after"],
        serde_json::json!({ "musiciansReadArchive": true }),
        "{details}"
    );

    // Null goes back to Lied's own.
    let none = color(serde_json::Value::Null);
    assert_eq!(patch_org(&ctx, &owner, p.org, none).await, 200);
    let (_, org) = get_json(&ctx, &format!("/v1/orgs/{}", p.org), &owner).await;
    assert_eq!(org["accentColor"], serde_json::Value::Null, "{org}");
}

/// Only the owner (or a system admin) opens or closes the archive; every
/// change is audited; renaming stays the system admin's.
#[tokio::test]
async fn only_the_owner_opens_the_archive_and_it_is_audited() {
    let ctx = Ctx::new(200 * 1024 * 1024).await;
    let (org_id, arch) = seed_org_archivist(&ctx.state, "Stadtkapelle", "arch").await;
    let (_, owner) = seed_member(&ctx.state, org_id, "olga", membership::Role::Owner).await;
    let (_, conductor) = seed_member(&ctx.state, org_id, "carl", membership::Role::Conductor).await;
    let (_, musician) = seed_member(&ctx.state, org_id, "anna", membership::Role::Musician).await;
    let (_, outsider) = seed_guest(&ctx.state, "gus").await;
    let open = serde_json::json!({ "musiciansReadArchive": true });

    let (_, org) = get_json(&ctx, &format!("/v1/orgs/{org_id}"), &musician).await;
    assert_eq!(org["musiciansReadArchive"], false, "off by default: {org}");

    for token in [&arch, &conductor, &musician, &outsider] {
        assert_eq!(patch_org(&ctx, token, org_id, open.clone()).await, 403);
    }
    assert_eq!(
        audit_count(&ctx.pool, "organization.settings_change").await,
        0
    );

    // A stale ETag is 412, as for every PATCH.
    let stale = json_request("PATCH", &format!("/v1/orgs/{org_id}"), &owner, open.clone());
    assert_eq!(status_of(&ctx, stale).await, 412);

    assert_eq!(patch_org(&ctx, &owner, org_id, open.clone()).await, 200);
    let stored = organization::find_by_id(&ctx.state.db, org_id)
        .await
        .unwrap()
        .unwrap();
    assert!(stored.musicians_read_archive);
    assert_eq!(
        audit_count(&ctx.pool, "organization.settings_change").await,
        1
    );
    let details: serde_json::Value = sqlx::query_scalar(
        "SELECT payload FROM audit_log WHERE action = 'organization.settings_change'",
    )
    .fetch_one(&ctx.pool)
    .await
    .unwrap();
    assert_eq!(
        details["before"]["musiciansReadArchive"], false,
        "{details}"
    );
    assert_eq!(details["after"]["musiciansReadArchive"], true, "{details}");

    // Setting it to what it already is changes and audits nothing.
    assert_eq!(patch_org(&ctx, &owner, org_id, open).await, 200);
    assert_eq!(
        audit_count(&ctx.pool, "organization.settings_change").await,
        1
    );

    // An owner still cannot rename the org.
    let rename = serde_json::json!({ "name": "Kapelle" });
    assert_eq!(patch_org(&ctx, &owner, org_id, rename).await, 403);
}

async fn seed_tag(state: &AppState, org_id: Uuid, name: &str, arr_id: Uuid) -> Uuid {
    let tag = lied::domain::tag::create(&state.db, Uuid::now_v7(), org_id, name, None, None)
        .await
        .unwrap();
    lied::domain::tag::attach(&state.db, Uuid::now_v7(), arr_id, tag.id)
        .await
        .unwrap();
    tag.id
}

/// Collections, their items, sections and label choices, part assignments
/// and the org's tags follow the same read scope as arrangements (#123): a
/// restricted musician sees only the collections and items they hold a part
/// in, only their own assignments, and only the tags on pieces they may
/// read; anything else is 403, existing or not, so no programme names a
/// piece they don't play. With the archive open they read every collection
/// and tag, but still only their own assignments (the archive is not the
/// distribution plan). Staff read everything; a guest reads none of it.
#[tokio::test]
async fn a_restricted_musician_reads_only_the_collections_assignments_and_tags_of_their_parts() {
    let ctx = Ctx::new(200 * 1024 * 1024).await;
    let (org_id, arch) = seed_org_archivist(&ctx.state, "Stadtkapelle", "arch").await;
    let (_, owner) = seed_member(&ctx.state, org_id, "olga", membership::Role::Owner).await;
    let (anna_id, anna) = seed_member(&ctx.state, org_id, "anna", membership::Role::Musician).await;
    let (bert_id, _) = seed_member(&ctx.state, org_id, "bert", membership::Role::Musician).await;
    let (guest_id, guest) = seed_guest(&ctx.state, "gus").await;

    let radetzky = seed_arrangement(&ctx.state, org_id, "Radetzky March").await;
    let secret = seed_arrangement(&ctx.state, org_id, "Secret Piece").await;
    let flute = seed_voice(&ctx.state, radetzky, "Flute 1").await;
    let oboe = seed_voice(&ctx.state, radetzky, "Oboe 1").await;
    let clarinet = seed_voice(&ctx.state, secret, "Clarinet 1").await;
    let marsch = seed_tag(&ctx.state, org_id, "Marsch", radetzky).await;
    let geheim = seed_tag(&ctx.state, org_id, "Geheim", secret).await;

    // Spring: Radetzky (anna flute, bert oboe, the guest flute) and the
    // secret piece (bert only). Autumn: the secret piece only (bert).
    let (spring, radetzky_item) = seed_program_item(&ctx.state, org_id, radetzky).await;
    let secret_item = lied::domain::collection_item::create(
        &ctx.state.db,
        Uuid::now_v7(),
        spring,
        secret,
        lied::domain::collection_item::Placement {
            position: None,
            label: None,
        },
        None,
    )
    .await
    .unwrap()
    .id;
    let (autumn, autumn_item) = seed_program_item(&ctx.state, org_id, secret).await;
    let annas = assign(&ctx.state, radetzky_item, flute, anna_id).await;
    let berts = assign(&ctx.state, radetzky_item, oboe, bert_id).await;
    assign(&ctx.state, radetzky_item, flute, guest_id).await;
    assign(&ctx.state, secret_item, clarinet, bert_id).await;
    assign(&ctx.state, autumn_item, clarinet, bert_id).await;

    let colls = format!("/v1/orgs/{org_id}/collections");
    let s = format!("{colls}/{spring}");
    let a = format!("{colls}/{autumn}");
    let tags = format!("/v1/orgs/{org_id}/tags");
    let on_radetzky = format!("{s}/items/{radetzky_item}/assignments");
    let unknown = Uuid::now_v7();

    // ── archive closed (the default) ──
    let (status, page) = get_json(&ctx, &colls, &anna).await;
    assert_eq!(status, 200, "{page}");
    assert_eq!(total(&page), 1, "{page}");
    assert_eq!(page["items"][0]["id"], spring.to_string());
    let (_, programs) = get_json(&ctx, &format!("{colls}?filter[type]=program"), &anna).await;
    assert_eq!(total(&programs), 1, "{programs}");
    let (status, items) = get_json(&ctx, &format!("{s}/items"), &anna).await;
    assert_eq!(status, 200, "{items}");
    assert_eq!(items.as_array().unwrap().len(), 1, "{items}");
    assert_eq!(items[0]["id"], radetzky_item.to_string());
    assert!(!items.to_string().contains("Secret"), "{items}");
    let (_, mine) = get_json(&ctx, &on_radetzky, &anna).await;
    assert_eq!(total(&mine), 1, "{mine}");
    assert_eq!(mine["items"][0]["userId"], anna_id.to_string());
    // #126's `filter[userId]` cannot widen that: naming herself is a no-op,
    // naming anyone else is 403 like any out-of-scope read; the voice filter
    // narrows within her own.
    let (status, own) = get_json(
        &ctx,
        &format!("{on_radetzky}?filter[userId]={anna_id}"),
        &anna,
    )
    .await;
    assert_eq!(status, 200, "{own}");
    assert_eq!(total(&own), 1, "{own}");
    let (status, other) = get_json(
        &ctx,
        &format!("{on_radetzky}?filter[userId]={bert_id}"),
        &anna,
    )
    .await;
    assert_eq!(status, 403, "{other}");
    let (_, on_oboe) = get_json(
        &ctx,
        &format!("{on_radetzky}?filter[voiceId]={oboe}"),
        &anna,
    )
    .await;
    assert_eq!(total(&on_oboe), 0, "bert's oboe stays hidden: {on_oboe}");
    let (_, tag_page) = get_json(&ctx, &tags, &anna).await;
    assert_eq!(total(&tag_page), 1, "{tag_page}");
    assert_eq!(tag_page["items"][0]["id"], marsch.to_string());
    for uri in [
        s.clone(),
        format!("{s}/sections"),
        format!("{s}/items/{radetzky_item}"),
        format!("{on_radetzky}/{annas}"),
        format!("{tags}/{marsch}"),
    ] {
        assert_eq!(
            status_of(&ctx, get_request(&uri, &anna)).await,
            200,
            "{uri}"
        );
    }
    let closed = [
        a.clone(),
        format!("{a}/items"),
        format!("{a}/sections"),
        format!("{a}/label-choices"),
        format!("{a}/items/{autumn_item}"),
        format!("{a}/items/{autumn_item}/assignments"),
        format!("{s}/items/{secret_item}"),
        format!("{s}/items/{secret_item}/assignments"),
        format!("{tags}/{geheim}"),
    ];
    for uri in &closed {
        assert_eq!(status_of(&ctx, get_request(uri, &anna)).await, 403, "{uri}");
    }
    // Someone else's assignment, and ids that don't exist: the same 403.
    for uri in [
        format!("{on_radetzky}/{berts}"),
        format!("{on_radetzky}/{unknown}"),
        format!("{colls}/{unknown}"),
        format!("{colls}/{unknown}/items"),
        format!("{s}/items/{unknown}"),
        format!("{tags}/{unknown}"),
    ] {
        assert_eq!(
            status_of(&ctx, get_request(&uri, &anna)).await,
            403,
            "{uri}"
        );
    }

    // Staff read everything, and a missing id is 404 to them.
    let (_, staff_colls) = get_json(&ctx, &colls, &arch).await;
    assert_eq!(total(&staff_colls), 2, "{staff_colls}");
    let (_, staff_items) = get_json(&ctx, &format!("{s}/items"), &arch).await;
    assert_eq!(staff_items.as_array().unwrap().len(), 2, "{staff_items}");
    let (_, plan) = get_json(&ctx, &on_radetzky, &arch).await;
    assert_eq!(total(&plan), 3, "{plan}");
    let (_, berts_only) = get_json(
        &ctx,
        &format!("{on_radetzky}?filter[userId]={bert_id}"),
        &arch,
    )
    .await;
    assert_eq!(
        total(&berts_only),
        1,
        "staff filter by anyone: {berts_only}"
    );
    let (_, staff_tags) = get_json(&ctx, &tags, &arch).await;
    assert_eq!(total(&staff_tags), 2, "{staff_tags}");
    for uri in &closed {
        let status = status_of(&ctx, get_request(uri, &arch)).await;
        // A program has no label choices (409); everything else reads.
        assert!(
            status == 200 || uri.ends_with("label-choices"),
            "{uri}: {status}"
        );
    }
    assert_eq!(
        status_of(&ctx, get_request(&format!("{on_radetzky}/{berts}"), &arch)).await,
        200
    );
    assert_eq!(
        status_of(&ctx, get_request(&format!("{colls}/{unknown}"), &arch)).await,
        404
    );

    // A guest reads none of it on `/v1` (their parts are `/v1/me/parts`).
    for uri in [
        colls.clone(),
        s.clone(),
        format!("{s}/items"),
        format!("{s}/items/{radetzky_item}"),
        on_radetzky.clone(),
        tags.clone(),
        format!("{tags}/{marsch}"),
    ] {
        assert_eq!(
            status_of(&ctx, get_request(&uri, &guest)).await,
            403,
            "{uri}"
        );
    }

    // ── the owner opens the archive ──
    let open = serde_json::json!({ "musiciansReadArchive": true });
    assert_eq!(patch_org(&ctx, &owner, org_id, open).await, 200);
    let (_, page) = get_json(&ctx, &colls, &anna).await;
    assert_eq!(total(&page), 2, "{page}");
    let (_, items) = get_json(&ctx, &format!("{s}/items"), &anna).await;
    assert_eq!(items.as_array().unwrap().len(), 2, "{items}");
    let (_, tag_page) = get_json(&ctx, &tags, &anna).await;
    assert_eq!(total(&tag_page), 2, "{tag_page}");
    for uri in [
        a.clone(),
        format!("{a}/items"),
        format!("{a}/items/{autumn_item}"),
        format!("{s}/items/{secret_item}"),
        format!("{tags}/{geheim}"),
    ] {
        assert_eq!(
            status_of(&ctx, get_request(&uri, &anna)).await,
            200,
            "{uri}"
        );
    }
    // The plan stays private: their own assignments only.
    let (_, mine) = get_json(&ctx, &on_radetzky, &anna).await;
    assert_eq!(total(&mine), 1, "{mine}");
    let (_, none) = get_json(&ctx, &format!("{a}/items/{autumn_item}/assignments"), &anna).await;
    assert_eq!(total(&none), 0, "{none}");
    assert_eq!(
        status_of(&ctx, get_request(&format!("{on_radetzky}/{berts}"), &anna)).await,
        403
    );
    // A guest is never widened.
    assert_eq!(status_of(&ctx, get_request(&colls, &guest)).await, 403);
}

/// #124: a system admin who is not a member reads an org's whole archive and
/// writes to it over `/v1`, as an owner would, and as over WebDAV
/// (`domain::access::role_with_admin`).
#[tokio::test]
async fn a_non_member_system_admin_reads_and_writes_as_owner() {
    let ctx = Ctx::new(200 * 1024 * 1024).await;
    let (org_id, arch) = seed_org_archivist(&ctx.state, "Stadtkapelle", "arch").await;
    let (admin_id, admin) = seed_guest(&ctx.state, "root").await;
    sqlx::query(r#"UPDATE "user" SET is_system_admin = true WHERE id = $1"#)
        .bind(admin_id)
        .execute(&ctx.pool)
        .await
        .unwrap();
    let radetzky = seed_arrangement(&ctx.state, org_id, "Radetzky March").await;
    sqlx::query("UPDATE arrangement SET publisher = 'Edition X'")
        .execute(&ctx.pool)
        .await
        .unwrap();
    let flute = seed_voice(&ctx.state, radetzky, "Flute 1").await;
    let r = format!("/v1/orgs/{org_id}/arrangements/{radetzky}");
    let score = upload_pdf(&ctx, &arch, &format!("{r}/files"), PDF).await;

    let (status, page) = get_json(&ctx, &format!("/v1/orgs/{org_id}/arrangements"), &admin).await;
    assert_eq!(status, 200, "{page}");
    assert_eq!(total(&page), 1, "{page}");
    assert_eq!(page["items"][0]["publisher"], "Edition X", "staff fields");
    assert_eq!(
        status_of(&ctx, get_request(&format!("{r}/files/{score}"), &admin)).await,
        200
    );
    upload_pdf(&ctx, &admin, &format!("{r}/voices/{flute}/files"), PDF).await;

    // #123's readers follow the same scope: every collection, every
    // assignment (the distribution plan is staff data).
    let (anna_id, _anna) =
        seed_member(&ctx.state, org_id, "anna", membership::Role::Musician).await;
    let (collection, item) = seed_program_item(&ctx.state, org_id, radetzky).await;
    assign(&ctx.state, item, flute, anna_id).await;
    let colls = format!("/v1/orgs/{org_id}/collections");
    let (status, page) = get_json(&ctx, &colls, &admin).await;
    assert_eq!((status, total(&page)), (200, 1), "{page}");
    let assignments = format!("{colls}/{collection}/items/{item}/assignments");
    let (status, page) = get_json(&ctx, &assignments, &admin).await;
    assert_eq!((status, total(&page)), (200, 1), "{page}");
}

/// #126: the file lists sort (`createdAt`, default newest first; `name`) and
/// filter by `format`. Before, `?filter[format]=pdf` and `?sort=…` were
/// silently ignored and the unfiltered list came back.
#[tokio::test]
async fn file_lists_sort_and_filter_by_format() {
    let ctx = Ctx::new(200 * 1024 * 1024).await;
    let (org_id, token) = seed_org_archivist(&ctx.state, "Org", "arch").await;
    let arr_id = seed_arrangement(&ctx.state, org_id, "Symphony").await;
    let voice_id = seed_voice(&ctx.state, arr_id, "Flute").await;

    for base in [
        format!("/v1/orgs/{org_id}/arrangements/{arr_id}/files"),
        format!("/v1/orgs/{org_id}/arrangements/{arr_id}/voices/{voice_id}/files"),
    ] {
        for (filename, mime) in [
            ("beta.pdf", "application/pdf"),
            ("alpha.musicxml", "application/vnd.recordare.musicxml+xml"),
            ("gamma.pdf", "application/pdf"),
        ] {
            let up = ctx
                .app
                .clone()
                .oneshot(multipart_upload(&base, &token, filename, mime, PDF))
                .await
                .unwrap();
            assert_eq!(up.status(), axum::http::StatusCode::CREATED, "{filename}");
        }
        let names = |page: &serde_json::Value| -> Vec<String> {
            page["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|f| f["name"].as_str().unwrap().to_string())
                .collect()
        };

        let (status, page) = get_json(&ctx, &base, &token).await;
        assert_eq!(status, 200);
        assert_eq!(names(&page), ["gamma", "alpha", "beta"], "newest first");

        let (_, page) = get_json(&ctx, &format!("{base}?sort=name"), &token).await;
        assert_eq!(names(&page), ["alpha", "beta", "gamma"]);
        let (_, page) = get_json(&ctx, &format!("{base}?sort=createdAt:asc"), &token).await;
        assert_eq!(names(&page), ["beta", "alpha", "gamma"]);

        let (_, page) = get_json(
            &ctx,
            &format!("{base}?filter%5Bformat%5D=pdf&sort=name:desc"),
            &token,
        )
        .await;
        assert_eq!(names(&page), ["gamma", "beta"]);
        assert_eq!(total(&page), 2);
        let (_, page) = get_json(&ctx, &format!("{base}?filter[format]="), &token).await;
        assert_eq!(total(&page), 3, "an empty filter is no filter");

        let (status, page) = get_json(&ctx, &format!("{base}?filter[format]=mp3"), &token).await;
        assert_eq!(status, 400, "{page}");
        assert!(page["errors"].get("filter[format]").is_some(), "{page}");
        let (status, _) = get_json(&ctx, &format!("{base}?sort=size"), &token).await;
        assert_eq!(status, 400);
    }
}

// ---------------------------------------------------------------------------
// Versions (#117)
// ---------------------------------------------------------------------------

/// A context whose bucket keeps versions, as startup sets it up.
async fn versioned(max_files_per_voice: u32) -> Ctx {
    let ctx = Ctx::build(200 * 1024 * 1024, max_files_per_voice).await;
    lied::storage::ensure_versioning(&ctx.state.s3, &ctx.state.config.s3_bucket, 30)
        .await
        .expect("versioning on");
    ctx
}

async fn send(
    ctx: &Ctx,
    method: &str,
    uri: &str,
    token: &str,
) -> (axum::http::StatusCode, Vec<u8>) {
    let request = axum::http::Request::builder()
        .method(method)
        .uri(uri)
        .header(axum::http::header::AUTHORIZATION, format!("Bearer {token}"))
        .body(axum::body::Body::empty())
        .unwrap();
    let response = ctx.app.clone().oneshot(request).await.unwrap();
    (response.status(), body_bytes(response).await)
}

/// Replace the file at `uri`; returns the new file's id.
async fn replace_pdf(ctx: &Ctx, token: &str, uri: &str, bytes: &[u8]) -> Uuid {
    let (mut parts, body) =
        multipart_upload(uri, token, "part.pdf", "application/pdf", bytes).into_parts();
    parts.method = axum::http::Method::PUT;
    let response = ctx
        .app
        .clone()
        .oneshot(axum::http::Request::from_parts(parts, body))
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let file = body_json(response).await;
    file["id"].as_str().unwrap().parse().unwrap()
}

/// The versions listed at `file_uri`, as `(id, is current)`.
async fn versions(ctx: &Ctx, token: &str, file_uri: &str) -> Vec<(Uuid, bool)> {
    let (status, page) = get_json(ctx, &format!("{file_uri}/versions"), token).await;
    assert_eq!(status, 200, "{page}");
    let items = page["items"].as_array().unwrap();
    assert_eq!(total(&page), items.len() as i64);
    items
        .iter()
        .map(|v| {
            assert_eq!(
                v["expiresAt"].is_null(),
                v["isCurrent"] == true,
                "only superseded content has an end: {v}"
            );
            (
                v["id"].as_str().unwrap().parse().unwrap(),
                v["isCurrent"].as_bool().unwrap(),
            )
        })
        .collect()
}

/// #117: replaced content is listed, can be read, and comes back as a new
/// current file; what it replaces becomes a version, so that is undoable too.
#[tokio::test]
async fn an_older_version_is_listed_read_and_restored() {
    let ctx = versioned(50).await;
    let (org_id, token) = seed_org_archivist(&ctx.state, "Org", "arch").await;
    let arr_id = seed_arrangement(&ctx.state, org_id, "Overture").await;
    let voice_id = seed_voice(&ctx.state, arr_id, "Flute 1").await;
    let arrangement = format!("/v1/orgs/{org_id}/arrangements/{arr_id}");

    for files in [
        format!("{arrangement}/files"),
        format!("{arrangement}/voices/{voice_id}/files"),
    ] {
        let restores = audit_count(&ctx.pool, "file.restore_version").await;
        let first = upload_pdf(&ctx, &token, &files, b"%PDF first").await;
        let second = replace_pdf(&ctx, &token, &format!("{files}/{first}"), b"%PDF 2nd").await;
        let third = replace_pdf(&ctx, &token, &format!("{files}/{second}"), b"%PDF third").await;
        let expected = [(third, true), (second, false), (first, false)];
        assert_eq!(
            versions(&ctx, &token, &format!("{files}/{third}")).await,
            expected
        );
        // Any file of the history names it, so a stale id still works.
        assert_eq!(
            versions(&ctx, &token, &format!("{files}/{first}")).await,
            expected
        );
        let (_, page) = get_json(
            &ctx,
            &format!("{files}/{third}/versions?limit=1&offset=1"),
            &token,
        )
        .await;
        assert_eq!(total(&page), 3);
        assert_eq!(page["items"].as_array().unwrap().len(), 1);
        assert_eq!(page["items"][0]["id"], second.to_string());
        assert_eq!(page["items"][0]["size"], 8);

        let (_, page) = get_json(
            &ctx,
            &format!("{files}/{third}/versions?sort=createdAt:asc"),
            &token,
        )
        .await;
        assert_eq!(page["items"][0]["id"], first.to_string());

        // Look at the old content before restoring it, partially too.
        let version = format!("{files}/{third}/versions/{first}");
        let (status, body) = send(&ctx, "GET", &version, &token).await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(body, b"%PDF first");
        let mut ranged = get_request(&version, &token);
        ranged
            .headers_mut()
            .insert(axum::http::header::RANGE, "bytes=5-9".parse().unwrap());
        let response = ctx.app.clone().oneshot(ranged).await.unwrap();
        assert_eq!(response.status(), axum::http::StatusCode::PARTIAL_CONTENT);
        assert_eq!(body_bytes(response).await, b"first");

        let (status, body) = send(&ctx, "POST", &format!("{version}/restore"), &token).await;
        assert_eq!(status, axum::http::StatusCode::OK);
        let restored: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let fourth: Uuid = restored["id"].as_str().unwrap().parse().unwrap();
        assert!(![first, second, third].contains(&fourth));
        let (_, body) = send(&ctx, "GET", &format!("{files}/{fourth}"), &token).await;
        assert_eq!(body, b"%PDF first");
        assert_eq!(
            versions(&ctx, &token, &format!("{files}/{fourth}")).await,
            [
                (fourth, true),
                (third, false),
                (second, false),
                (first, false)
            ]
        );
        assert_eq!(
            audit_count(&ctx.pool, "file.restore_version").await,
            restores + 1
        );

        // Undo the restore.
        let undo = format!("{files}/{fourth}/versions/{third}/restore");
        let (status, body) = send(&ctx, "POST", &undo, &token).await;
        assert_eq!(status, axum::http::StatusCode::OK);
        let restored: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let current = format!("{files}/{}", restored["id"].as_str().unwrap());
        let (_, body) = send(&ctx, "GET", &current, &token).await;
        assert_eq!(body, b"%PDF third");

        // The current file is not an older version of itself.
        let (status, _) = send(
            &ctx,
            "POST",
            &format!(
                "{current}/versions/{}/restore",
                restored["id"].as_str().unwrap()
            ),
            &token,
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::CONFLICT);
    }
    let payload: serde_json::Value = sqlx::query_scalar(
        "SELECT payload FROM audit_log WHERE action = 'file.restore_version' ORDER BY at DESC LIMIT 1",
    )
    .fetch_one(&ctx.pool)
    .await
    .unwrap();
    assert_eq!(payload["bytes"], 10);
    assert!(payload["restoredFrom"].is_string() && payload["replaced"].is_string());
}

/// #117: a deleted file comes back through its versions, even the content
/// that is still on top in the store, and counts against the voice's limit
/// like any new file.
#[tokio::test]
async fn a_deleted_file_is_restored_from_its_versions() {
    let ctx = versioned(1).await;
    let (org_id, token) = seed_org_archivist(&ctx.state, "Org", "arch").await;
    let arr_id = seed_arrangement(&ctx.state, org_id, "Overture").await;
    let files = format!("/v1/orgs/{org_id}/arrangements/{arr_id}/files");
    let old = upload_pdf(&ctx, &token, &files, b"%PDF old").await;
    let last = replace_pdf(&ctx, &token, &format!("{files}/{old}"), b"%PDF last").await;
    let (status, _) = send(&ctx, "DELETE", &format!("{files}/{last}"), &token).await;
    assert_eq!(status, axum::http::StatusCode::NO_CONTENT);

    let (_, page) = get_json(&ctx, &format!("{files}/{last}/versions"), &token).await;
    let listed: Vec<(&str, &serde_json::Value)> = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| (v["id"].as_str().unwrap(), &v["isCurrent"]))
        .collect();
    let (old_id, last_id) = (old.to_string(), last.to_string());
    assert_eq!(
        listed,
        [
            (last_id.as_str(), &false.into()),
            (old_id.as_str(), &false.into())
        ]
    );

    // The voice is full: a file of another name took the one place.
    let request = multipart_upload(&files, &token, "other.pdf", "application/pdf", PDF);
    let other = body_json(ctx.app.clone().oneshot(request).await.unwrap()).await;
    let restore = |id: Uuid| format!("{files}/{last}/versions/{id}/restore");
    let (status, _) = send(&ctx, "POST", &restore(last), &token).await;
    assert_eq!(status, axum::http::StatusCode::CONFLICT);
    let other = format!("{files}/{}", other["id"].as_str().unwrap());
    send(&ctx, "DELETE", &other, &token).await;

    for (id, content) in [(last, &b"%PDF last"[..]), (old, b"%PDF old")] {
        let (status, body) = send(&ctx, "POST", &restore(id), &token).await;
        assert_eq!(status, axum::http::StatusCode::OK);
        let restored: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let current = format!("{files}/{}", restored["id"].as_str().unwrap());
        let (_, body) = send(&ctx, "GET", &current, &token).await;
        assert_eq!(body, content);
    }
}

/// #117: content the store has given up is neither listed nor restorable.
#[tokio::test]
async fn a_version_the_store_no_longer_holds_is_not_offered() {
    let ctx = versioned(50).await;
    let (org_id, token) = seed_org_archivist(&ctx.state, "Org", "arch").await;
    let arr_id = seed_arrangement(&ctx.state, org_id, "Overture").await;
    let files = format!("/v1/orgs/{org_id}/arrangements/{arr_id}/files");
    let old = upload_pdf(&ctx, &token, &files, b"%PDF old").await;
    let new = replace_pdf(&ctx, &token, &format!("{files}/{old}"), b"%PDF new").await;

    // What the lifecycle rule does once the window is over.
    let (key, version_id): (String, String) = sqlx::query_as(
        "SELECT a.payload->>'key', f.storage_version_id
         FROM file f JOIN audit_log a ON a.target_id = f.id WHERE f.id = $1",
    )
    .bind(old)
    .fetch_one(&ctx.pool)
    .await
    .unwrap();
    ctx.state
        .s3
        .delete_object()
        .bucket(&ctx.state.config.s3_bucket)
        .key(&key)
        .version_id(&version_id)
        .send()
        .await
        .expect("drop the old version");

    let current = format!("{files}/{new}");
    assert_eq!(versions(&ctx, &token, &current).await, [(new, true)]);
    let version = format!("{current}/versions/{old}");
    for (method, uri) in [
        ("GET", version.clone()),
        ("POST", format!("{version}/restore")),
    ] {
        let (status, _) = send(&ctx, method, &uri, &token).await;
        assert_eq!(status, axum::http::StatusCode::NOT_FOUND, "{method}");
    }
    let (_, body) = send(&ctx, "GET", &current, &token).await;
    assert_eq!(body, b"%PDF new", "the refused restore changed nothing");
}

/// #117: a file that never recorded its version (stored before the column
/// existed), or whose recorded one the store does not know (a bucket rebuilt
/// from a backup), records it when it is replaced or deleted: its content
/// is not lost to the history.
#[tokio::test]
async fn a_file_without_a_usable_version_records_it_when_replaced_or_deleted() {
    let ctx = versioned(50).await;
    let (org_id, token) = seed_org_archivist(&ctx.state, "Org", "arch").await;
    let arr_id = seed_arrangement(&ctx.state, org_id, "Overture").await;
    let files = format!("/v1/orgs/{org_id}/arrangements/{arr_id}/files");
    let mut id = upload_pdf(&ctx, &token, &files, b"%PDF 0").await;
    let unknown = Uuid::new_v4().to_string();
    for (n, recorded) in [None, Some(unknown.as_str())].into_iter().enumerate() {
        sqlx::query("UPDATE file SET storage_version_id = $2 WHERE id = $1")
            .bind(id)
            .bind(recorded)
            .execute(&ctx.pool)
            .await
            .unwrap();
        // The live file is listed whatever it has recorded.
        assert_eq!(
            versions(&ctx, &token, &format!("{files}/{id}")).await[0],
            (id, true)
        );
        let content = format!("%PDF {}", n + 1);
        let new = replace_pdf(&ctx, &token, &format!("{files}/{id}"), content.as_bytes()).await;
        let (status, body) =
            send(&ctx, "GET", &format!("{files}/{new}/versions/{id}"), &token).await;
        assert_eq!(status, axum::http::StatusCode::OK, "{recorded:?}");
        assert_eq!(body, format!("%PDF {n}").as_bytes());
        id = new;
    }

    // Deleted, and the name then used for a new upload.
    sqlx::query("UPDATE file SET storage_version_id = NULL WHERE id = $1")
        .bind(id)
        .execute(&ctx.pool)
        .await
        .unwrap();
    send(&ctx, "DELETE", &format!("{files}/{id}"), &token).await;
    let new = upload_pdf(&ctx, &token, &files, b"%PDF new").await;
    let version = format!("{files}/{new}/versions/{id}");
    let (status, body) = send(&ctx, "GET", &version, &token).await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(body, b"%PDF 2");
}

/// #117: the history is for whoever may replace the file, and stays inside
/// its organization, arrangement and file.
#[tokio::test]
async fn file_versions_are_scoped_and_for_editors_only() {
    let ctx = versioned(50).await;
    let (org_id, token) = seed_org_archivist(&ctx.state, "Org", "arch").await;
    let (other_org, stranger) = seed_org_archivist(&ctx.state, "Other", "other").await;
    let arr_id = seed_arrangement(&ctx.state, org_id, "Overture").await;
    let voice_id = seed_voice(&ctx.state, arr_id, "Flute 1").await;
    let arrangement = format!("/v1/orgs/{org_id}/arrangements/{arr_id}");
    let files = format!("{arrangement}/files");
    let old = upload_pdf(&ctx, &token, &files, b"%PDF old").await;
    let new = replace_pdf(&ctx, &token, &format!("{files}/{old}"), b"%PDF new").await;
    let voice_files = format!("{arrangement}/voices/{voice_id}/files");
    let voice_file = upload_pdf(&ctx, &token, &voice_files, b"%PDF voice").await;
    let (_, conductor) = seed_member(&ctx.state, org_id, "cond", membership::Role::Conductor).await;

    let calls = |base: &str, file: Uuid, version: Uuid| {
        let versions = format!("{base}/{file}/versions");
        [
            ("GET", versions.clone()),
            ("GET", format!("{versions}/{version}")),
            ("POST", format!("{versions}/{version}/restore")),
        ]
    };
    for (method, uri) in calls(&files, new, old) {
        for (who, token) in [("conductor", &conductor), ("stranger", &stranger)] {
            let (status, _) = send(&ctx, method, &uri, token).await;
            assert_eq!(status, 403, "{who} {method} {uri}");
        }
    }
    // Under the other org's own path, the file is not there.
    let elsewhere = format!("/v1/orgs/{other_org}/arrangements/{arr_id}/files");
    for (method, uri) in calls(&elsewhere, new, old) {
        assert_eq!(send(&ctx, method, &uri, &stranger).await.0, 404, "{uri}");
    }
    // A full-score file is not a voice's, and another file's version is not
    // this one's.
    for (method, uri) in calls(&voice_files, new, old) {
        assert_eq!(send(&ctx, method, &uri, &token).await.0, 404, "{uri}");
    }
    for (method, uri) in &calls(&voice_files, voice_file, old)[1..] {
        assert_eq!(send(&ctx, method, uri, &token).await.0, 404, "{uri}");
    }
}

/// #117: `png` and `jpg` share a slot (one `image` format) but not a storage
/// key; restoring across them brings the right bytes and type back.
#[tokio::test]
async fn an_image_version_of_another_type_is_restored() {
    let ctx = versioned(50).await;
    let (org_id, token) = seed_org_archivist(&ctx.state, "Org", "arch").await;
    let arr_id = seed_arrangement(&ctx.state, org_id, "Overture").await;
    let files = format!("/v1/orgs/{org_id}/arrangements/{arr_id}/files");
    let upload = |name: &'static str, mime: &'static str, bytes: &'static [u8]| {
        let request = multipart_upload(&files, &token, name, mime, bytes);
        let app = ctx.app.clone();
        async move { body_json(app.oneshot(request).await.unwrap()).await }
    };
    let png = upload("cover.png", "image/png", b"png bytes").await;
    let png_id = png["id"].as_str().unwrap();
    send(&ctx, "DELETE", &format!("{files}/{png_id}"), &token).await;
    let jpg = upload("cover.jpg", "image/jpeg", b"jpg bytes").await;
    let jpg_id = jpg["id"].as_str().unwrap();

    let (status, body) = send(
        &ctx,
        "POST",
        &format!("{files}/{jpg_id}/versions/{png_id}/restore"),
        &token,
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    let restored: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(restored["mimeType"], "image/png");
    let current = format!("{files}/{}", restored["id"].as_str().unwrap());
    assert_eq!(send(&ctx, "GET", &current, &token).await.1, b"png bytes");
    let (_, jpg) = send(&ctx, "GET", &format!("{current}/versions/{jpg_id}"), &token).await;
    assert_eq!(jpg, b"jpg bytes");
}

/// Forget what #117 records, as for a file stored before it.
async fn forget_version(ctx: &Ctx, id: Uuid) {
    sqlx::query("UPDATE file SET storage_version_id = NULL WHERE id = $1")
        .bind(id)
        .execute(&ctx.pool)
        .await
        .unwrap();
}

async fn org_files(ctx: &Ctx) -> (String, String) {
    let (org_id, token) = seed_org_archivist(&ctx.state, "Org", "arch").await;
    let arr_id = seed_arrangement(&ctx.state, org_id, "Overture").await;
    (
        token,
        format!("/v1/orgs/{org_id}/arrangements/{arr_id}/files"),
    )
}

async fn content(ctx: &Ctx, token: &str, uri: &str) -> Vec<u8> {
    let (status, body) = send(ctx, "GET", uri, token).await;
    assert_eq!(status, axum::http::StatusCode::OK, "{uri}");
    body
}

/// PR #139 review: an object older than the bucket's versioning has the
/// version id `null`, and is kept and restorable like any other.
#[tokio::test]
async fn a_file_older_than_bucket_versioning_is_restorable() {
    let ctx = Ctx::build(200 * 1024 * 1024, 50).await;
    let (token, files) = org_files(&ctx).await;
    let old = upload_pdf(&ctx, &token, &files, b"%PDF old").await;
    lied::storage::ensure_versioning(&ctx.state.s3, &ctx.state.config.s3_bucket, 30)
        .await
        .unwrap();
    let new = replace_pdf(&ctx, &token, &format!("{files}/{old}"), b"%PDF new").await;
    let current = format!("{files}/{new}");
    assert_eq!(
        versions(&ctx, &token, &current).await,
        [(new, true), (old, false)]
    );
    let (status, body) = send(
        &ctx,
        "POST",
        &format!("{current}/versions/{old}/restore"),
        &token,
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    let restored: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let restored = format!("{files}/{}", restored["id"].as_str().unwrap());
    assert_eq!(content(&ctx, &token, &restored).await, b"%PDF old");
}

/// PR #139 review: a file deleted before versions were recorded is still on
/// top in the store, so it is offered; and its content stays reachable when
/// its name is used again.
#[tokio::test]
async fn a_file_deleted_before_versions_were_recorded_is_kept() {
    let ctx = versioned(50).await;
    let (token, files) = org_files(&ctx).await;
    let old = upload_pdf(&ctx, &token, &files, b"%PDF old").await;
    let gone = format!("{files}/{old}");
    send(&ctx, "DELETE", &gone, &token).await;
    forget_version(&ctx, old).await;

    let (_, page) = get_json(&ctx, &format!("{gone}/versions"), &token).await;
    assert_eq!(total(&page), 1, "{page}");
    assert_eq!(
        content(&ctx, &token, &format!("{gone}/versions/{old}")).await,
        b"%PDF old"
    );

    let new = upload_pdf(&ctx, &token, &files, b"%PDF new").await;
    assert_eq!(
        content(&ctx, &token, &format!("{files}/{new}/versions/{old}")).await,
        b"%PDF old"
    );
}

/// An upload whose bytes arrive when the test says so.
struct HeldBack(
    Option<tokio::sync::oneshot::Receiver<()>>,
    Option<&'static [u8]>,
);

impl lied::storage::ChunkSource for HeldBack {
    async fn next_chunk(&mut self) -> Result<Option<bytes::Bytes>, lied::storage::StorageError> {
        if let Some(go) = self.0.take() {
            go.await.unwrap();
        }
        Ok(self.1.take().map(bytes::Bytes::from_static))
    }
}

/// PR #139 review: a slow upload that finishes after a restore took its place
/// must not bury the restored content.
#[tokio::test]
async fn a_restore_during_a_slow_upload_keeps_its_content() {
    let ctx = versioned(50).await;
    let (token, files) = org_files(&ctx).await;
    let first = upload_pdf(&ctx, &token, &files, b"%PDF first").await;
    let second = replace_pdf(&ctx, &token, &format!("{files}/{first}"), b"%PDF second").await;

    let old = lied::domain::file::find_by_id(&ctx.pool, second)
        .await
        .unwrap()
        .unwrap();
    let (go, wait) = tokio::sync::oneshot::channel();
    let slow = lied::file_service::store_replacement(
        &ctx.state,
        &old,
        "application/pdf",
        None,
        HeldBack(Some(wait), Some(b"%PDF slow")),
    );
    let during = async {
        // The slow upload's row is live once the second file's is not.
        while lied::domain::file::find_by_id(&ctx.pool, second)
            .await
            .unwrap()
            .is_some()
        {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        let (status, body) = send(
            &ctx,
            "POST",
            &format!("{files}/{second}/versions/{first}/restore"),
            &token,
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::OK);
        go.send(()).unwrap();
        let restored: serde_json::Value = serde_json::from_slice(&body).unwrap();
        restored["id"].as_str().unwrap().parse::<Uuid>().unwrap()
    };
    let (slow, restored) = tokio::join!(slow, during);
    let slow = slow.expect("the slow upload itself is stored");

    let current = format!("{files}/{restored}");
    assert_eq!(content(&ctx, &token, &current).await, b"%PDF first");
    assert_eq!(
        content(
            &ctx,
            &token,
            &format!("{current}/versions/{}", slow.file.id)
        )
        .await,
        b"%PDF slow",
        "what the slow upload stored is a version"
    );
}

/// PR #139 review: a client that goes away mid-restore does not leave it half
/// done.
#[tokio::test]
async fn a_restore_finishes_without_its_client() {
    let ctx = versioned(50).await;
    let (token, files) = org_files(&ctx).await;
    let old = upload_pdf(&ctx, &token, &files, b"%PDF old").await;
    let new = replace_pdf(&ctx, &token, &format!("{files}/{old}"), b"%PDF new").await;
    let live = lied::domain::file::find_by_id(&ctx.pool, new)
        .await
        .unwrap()
        .unwrap();
    let by = lied::domain::audit_log::AuditContext {
        actor_user_id: None,
        org_id: None,
        request_id: None,
    };
    // Polled once, then dropped, as the server does with a closed connection.
    tokio::select! {
        biased;
        _ = lied::file_history::restore(&ctx.state, &live, old, by) => panic!("finished at once"),
        () = std::future::ready(()) => {}
    }
    let waited = std::time::Instant::now();
    while audit_count(&ctx.pool, "file.restore_version").await == 0 {
        assert!(
            waited.elapsed().as_secs() < 20,
            "the restore never finished"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let restored: Uuid = sqlx::query_scalar("SELECT id FROM file WHERE deleted_at IS NULL")
        .fetch_one(&ctx.pool)
        .await
        .unwrap();
    assert_eq!(
        content(&ctx, &token, &format!("{files}/{restored}")).await,
        b"%PDF old"
    );
}

/// PR #139 review: a deleted voice's slug can be reused, and both then share
/// storage keys. When the old voice is back, its file's history says that its
/// content was stored over, and restoring it repairs it.
#[tokio::test]
async fn a_live_file_whose_content_was_stored_over_can_be_repaired() {
    let ctx = versioned(50).await;
    let (token, files) = org_files(&ctx).await;
    let id = upload_pdf(&ctx, &token, &files, b"%PDF mine").await;
    let key: String =
        sqlx::query_scalar("SELECT payload->>'key' FROM audit_log WHERE target_id = $1")
            .bind(id)
            .fetch_one(&ctx.pool)
            .await
            .unwrap();
    lied::storage::upload_bytes(
        &ctx.state.s3,
        &ctx.state.config.s3_bucket,
        &key,
        "application/pdf",
        1024,
        bytes::Bytes::from_static(b"%PDF other"),
    )
    .await
    .unwrap();

    let uri = format!("{files}/{id}");
    let (_, page) = get_json(&ctx, &format!("{uri}/versions"), &token).await;
    assert_eq!(page["items"][0]["isCurrent"], true);
    assert!(page["items"][0]["expiresAt"].is_string(), "{page}");
    let (status, body) = send(
        &ctx,
        "POST",
        &format!("{uri}/versions/{id}/restore"),
        &token,
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    let restored: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let restored = format!("{files}/{}", restored["id"].as_str().unwrap());
    assert_eq!(content(&ctx, &token, &restored).await, b"%PDF mine");
}

/// #147: a device token downloads its user's own parts and nothing else, even
/// for an archivist, who reads and writes everything with a full token.
#[tokio::test]
async fn a_device_token_downloads_only_the_users_own_parts() {
    let ctx = Ctx::new(200 * 1024 * 1024).await;
    let p = seed_part_with_files(&ctx).await;
    let arch = ctx.state.jwt_keyring.verify(&p.archivist).unwrap().sub;
    let (device, _) = ctx
        .state
        .jwt_keyring
        .mint_scoped(arch, None, lied::auth::jwt::TokenScope::Device)
        .unwrap();
    let annas = upload_pdf(&ctx, &p.archivist, &p.files, b"%PDF anna").await;
    let own_voice = seed_voice(&ctx.state, p.arrangement, "Flute 2").await;
    let own_files = p
        .files
        .replace(&p.voice.to_string(), &own_voice.to_string());
    let own = upload_pdf(&ctx, &p.archivist, &own_files, b"%PDF own").await;
    let (annas, own) = (format!("{}/{annas}", p.files), format!("{own_files}/{own}"));
    let status = |uri: String| {
        let request = axum::http::Request::builder()
            .uri(uri)
            .header("authorization", format!("Bearer {device}"))
            .body(axum::body::Body::empty())
            .unwrap();
        let app = ctx.app.clone();
        async move { app.oneshot(request).await.unwrap().status().as_u16() }
    };

    assert_eq!(status(own.clone()).await, 403, "not assigned yet");
    let (_, item) = seed_program_item(&ctx.state, p.org, p.arrangement).await;
    assign(&ctx.state, item, own_voice, arch).await;
    assert_eq!(content(&ctx, &device, &own).await, b"%PDF own");
    let (_, page) = my_parts(&ctx, &device, "").await;
    assert_eq!(page["total"], 1, "{page}");

    assert_eq!(status(annas.clone()).await, 403);
    assert_eq!(content(&ctx, &p.archivist, &annas).await, b"%PDF anna");
}
