//! Integration tests for issue #32 (console file-management screens).
//!
//! These drive the `/admin` tree over real HTTP (a session-cookie login, then
//! the rendered form contracts — the CSRF hidden field and the `?csrf=` query
//! token the multipart forms carry), against a real Postgres **and** a real
//! MinIO. The `/v1` file suite (`tests/files.rs`) already covers the shared
//! `file_service`; what is exercised here is the console-specific half that
//! only the browser surface has:
//!   - role gating on the screens (archivist writes, conductor read-only,
//!     plain musician denied);
//!   - the CSRF contract for streaming multipart posts;
//!   - upload → replace → delete → restore round trip incl. audit;
//!   - the friendly 415 / 413 error pages;
//!   - filenames can't inject path segments into the derived storage key.

mod common;

use std::net::SocketAddr;
use std::sync::Arc;

use lied::auth;
use lied::config::{AppConfig, Secret};
use lied::domain::{arrangement, file, membership, organization, user, voice};
use lied::state::AppState;
use lied::storage;
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

const BOUNDARY: &str = "X-LIED-CONSOLE-BOUNDARY";
const PASSWORD: &str = "console-test-password";
const PDF: &[u8] = b"%PDF-1.4\n1 0 obj<<>>endobj\ntrailer<<>>\n%%EOF\n";
const PDF_V2: &[u8] = b"%PDF-1.4\nreplacement bytes\ntrailer<<>>\n%%EOF\n";

// ---------------------------------------------------------------------------
// Harness (Postgres + MinIO, as in tests/files.rs)
// ---------------------------------------------------------------------------

struct Ctx {
    _pg: common::SharedServer,
    _store: common::SharedServer,
    pool: PgPool,
    app: axum::Router,
    state: AppState,
}

impl Ctx {
    async fn new(max_upload_bytes: u64) -> Self {
        Self::with_page_size(max_upload_bytes, 200).await
    }

    async fn with_page_size(max_upload_bytes: u64, max_page_size: u32) -> Self {
        Self::build(max_upload_bytes, max_page_size, 50).await
    }

    async fn with_max_files(max_files_per_voice: u32) -> Self {
        Self::build(200 * 1024 * 1024, 200, max_files_per_voice).await
    }

    async fn build(max_upload_bytes: u64, max_page_size: u32, max_files_per_voice: u32) -> Self {
        let (pg, pool) = common::test_db().await;

        // Object storage: the pinned RustFS image (tests/common).
        let (store, endpoint, bucket) = common::test_bucket().await;

        let state = test_state(
            pool.clone(),
            test_config(
                endpoint,
                bucket,
                max_upload_bytes,
                max_page_size,
                max_files_per_voice,
            ),
        );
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
    max_page_size: u32,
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
        jwt_signing_key: Secret::from("test-signing-key-material-console-files".to_string()),
        jwt_lifetime_days: 30,
        max_upload_bytes,
        max_request_bytes: 256 * 1024,
        max_files_per_voice,
        max_arrangements_per_org: None,
        max_page_size,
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

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

/// An org plus one member per role we care about, all sharing [`PASSWORD`].
struct Fixture {
    org_id: Uuid,
    arr_id: Uuid,
    voice_id: Uuid,
    org_slug: String,
    arr_slug: String,
    voice_slug: String,
}

async fn seed(state: &AppState) -> Fixture {
    let org_id = Uuid::now_v7();
    let org_slug = organization::slugify("Console Orchestra");
    organization::create(&state.db, org_id, "Console Orchestra", &org_slug, None)
        .await
        .expect("org");

    for (username, role) in [
        ("arch", membership::Role::Archivist),
        ("cond", membership::Role::Conductor),
        ("mus", membership::Role::Musician),
    ] {
        let uid = seed_user(state, username).await;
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
    }

    let arr_id = Uuid::now_v7();
    let arr_slug = arrangement::slugify("Overture");
    arrangement::create(
        &state.db,
        arr_id,
        org_id,
        &arr_slug,
        arrangement::ArrangementFields {
            title: "Overture",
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

    let voice_id = Uuid::now_v7();
    let voice_slug = voice::slugify("Flute 1");
    let instrument_id = sqlx::query_scalar!(r#"SELECT id FROM instrument ORDER BY key LIMIT 1"#)
        .fetch_one(&state.db)
        .await
        .expect("instrument");
    voice::create(
        &state.db,
        voice_id,
        arr_id,
        "Flute 1",
        &voice_slug,
        &[instrument_id],
        lied::domain::voice::NewPartNumber::Set(None),
        None,
    )
    .await
    .expect("voice");

    Fixture {
        org_id,
        arr_id,
        voice_id,
        org_slug,
        arr_slug,
        voice_slug,
    }
}

async fn seed_user(state: &AppState, username: &str) -> Uuid {
    let hash = auth::password::hash_password(PASSWORD).expect("hash");
    let id = Uuid::now_v7();
    user::create(
        &state.db,
        id,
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
    id
}

// ---------------------------------------------------------------------------
// HTTP helpers: session login + the form contracts the console renders
// ---------------------------------------------------------------------------

fn with_peer_ip<B>(mut request: axum::http::Request<B>) -> axum::http::Request<B> {
    request
        .extensions_mut()
        .insert(axum::extract::ConnectInfo(SocketAddr::from((
            [127, 0, 0, 1],
            9000,
        ))));
    request
}

/// A logged-in browser: the `lied_session` cookie value.
struct Browser {
    cookie: String,
}

impl Browser {
    /// Log in over HTTP exactly as the login form does (the login POST is
    /// deliberately CSRF-exempt, so no token is needed here).
    async fn login(app: &axum::Router, username: &str) -> Self {
        let body = format!("username={username}&password={PASSWORD}");
        let request = with_peer_ip(
            axum::http::Request::builder()
                .method("POST")
                .uri("/admin/login")
                .header(
                    axum::http::header::CONTENT_TYPE,
                    "application/x-www-form-urlencoded",
                )
                .body(axum::body::Body::from(body))
                .unwrap(),
        );
        let response = app.clone().oneshot(request).await.expect("login runs");
        assert_eq!(
            response.status(),
            axum::http::StatusCode::SEE_OTHER,
            "login must redirect on success"
        );
        let cookie = response
            .headers()
            .get_all(axum::http::header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .filter_map(|v| v.split(';').next())
            .find(|c| c.starts_with(auth::session::SESSION_COOKIE_NAME))
            .expect("login must set a session cookie")
            .to_string();
        Self { cookie }
    }

    fn get(&self, uri: &str) -> axum::http::Request<axum::body::Body> {
        with_peer_ip(
            axum::http::Request::builder()
                .method("GET")
                .uri(uri)
                .header(axum::http::header::COOKIE, &self.cookie)
                .body(axum::body::Body::empty())
                .unwrap(),
        )
    }

    fn post_form(&self, uri: &str, body: String) -> axum::http::Request<axum::body::Body> {
        with_peer_ip(
            axum::http::Request::builder()
                .method("POST")
                .uri(uri)
                .header(axum::http::header::COOKIE, &self.cookie)
                .header(
                    axum::http::header::CONTENT_TYPE,
                    "application/x-www-form-urlencoded",
                )
                .body(axum::body::Body::from(body))
                .unwrap(),
        )
    }

    fn post_file(
        &self,
        uri: &str,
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
        with_peer_ip(
            axum::http::Request::builder()
                .method("POST")
                .uri(uri)
                .header(axum::http::header::COOKIE, &self.cookie)
                .header(
                    axum::http::header::CONTENT_TYPE,
                    format!("multipart/form-data; boundary={BOUNDARY}"),
                )
                .body(axum::body::Body::from(body))
                .unwrap(),
        )
    }
}

async fn body_text(response: axum::response::Response) -> String {
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Fetch a file screen and return `(status, html)`.
async fn load_page(
    app: &axum::Router,
    browser: &Browser,
    uri: &str,
) -> (axum::http::StatusCode, String) {
    let response = app
        .clone()
        .oneshot(browser.get(uri))
        .await
        .expect("page request runs");
    (response.status(), body_text(response).await)
}

/// The session's CSRF token as the middleware hands it to the client: the
/// readable `lied_csrf` cookie set on safe requests. Needed for a role that
/// renders no write form (and therefore embeds no token in the HTML) but must
/// still be shown to fail on *authorization*, not on CSRF.
async fn session_csrf(app: &axum::Router, browser: &Browser, uri: &str) -> String {
    let response = app
        .clone()
        .oneshot(browser.get(uri))
        .await
        .expect("page request runs");
    response
        .headers()
        .get_all(axum::http::header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .filter_map(|v| v.split(';').next())
        .find_map(|c| c.strip_prefix("lied_csrf="))
        .expect("safe requests must hand the client a readable CSRF cookie")
        .to_string()
}

/// The CSRF token the page embeds in its multipart form actions (`?csrf=…`) —
/// the query-token half of the double-submit pair that only the streaming
/// upload/replace posts may use.
fn upload_csrf(html: &str) -> String {
    let marker = "?csrf=";
    let start = html.find(marker).expect("page must render an upload form") + marker.len();
    html[start..]
        .split('"')
        .next()
        .expect("token is quoted")
        .to_string()
}

/// The CSRF token the page embeds as a hidden field, used by the urlencoded
/// delete/undelete forms.
fn form_csrf(html: &str) -> String {
    let marker = "name=\"csrf_token\" value=\"";
    let start = html.find(marker).expect("page must render a csrf field") + marker.len();
    html[start..]
        .split('"')
        .next()
        .expect("token is quoted")
        .to_string()
}

async fn audit_count(pool: &PgPool, action: &str) -> i64 {
    sqlx::query_scalar(r#"SELECT count(*) FROM audit_log WHERE action = $1"#)
        .bind(action)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// The payload of the most recent audit row for `action`.
async fn latest_audit_payload(pool: &PgPool, action: &str) -> serde_json::Value {
    sqlx::query_scalar(
        r#"SELECT payload FROM audit_log WHERE action = $1 ORDER BY at DESC LIMIT 1"#,
    )
    .bind(action)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Upload one file through the console, returning the page HTML afterwards.
async fn upload(app: &axum::Router, browser: &Browser, files_url: &str, filename: &str) {
    let (_, html) = load_page(app, browser, files_url).await;
    let token = upload_csrf(&html);
    let response = app
        .clone()
        .oneshot(browser.post_file(
            &format!("{files_url}?csrf={token}"),
            filename,
            "application/pdf",
            PDF,
        ))
        .await
        .expect("upload runs");
    assert_eq!(
        response.status(),
        axum::http::StatusCode::SEE_OTHER,
        "upload of {filename} should succeed"
    );
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[tokio::test]
async fn archivist_uploads_replaces_deletes_and_restores_a_score_file() {
    let ctx = Ctx::new(200 * 1024 * 1024).await;
    let fx = seed(&ctx.state).await;
    let browser = Browser::login(&ctx.app, "arch").await;
    let files_url = format!("/admin/orgs/{}/arrangements/{}/files", fx.org_id, fx.arr_id);

    // --- upload ---
    let (status, html) = load_page(&ctx.app, &browser, &files_url).await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert!(html.contains("No files yet."), "empty state renders");
    let token = upload_csrf(&html);

    let response = ctx
        .app
        .clone()
        .oneshot(browser.post_file(
            &format!("{files_url}?csrf={token}"),
            "score.pdf",
            "application/pdf",
            PDF,
        ))
        .await
        .expect("upload runs");
    assert_eq!(
        response.status(),
        axum::http::StatusCode::SEE_OTHER,
        "a successful console upload redirects back to the list"
    );

    let (files, _) = file::list(&ctx.pool, fx.arr_id, None, 50, 0).await.unwrap();
    assert_eq!(files.len(), 1);
    let original = files[0].clone();
    assert_eq!(original.name, "score");
    assert_eq!(original.format, lied::domain::file::FileFormat::Pdf);
    assert_eq!(audit_count(&ctx.pool, "file.create").await, 1);

    // The list surfaces the transparency columns (format / MIME / size).
    let (_, html) = load_page(&ctx.app, &browser, &files_url).await;
    assert!(html.contains("application/pdf"), "MIME type is shown");
    assert!(
        html.contains(&format!("{} B", PDF.len())),
        "object size is shown"
    );

    // --- replace: new row, old row soft-deleted, same derived key, new bytes ---
    let token = upload_csrf(&html);
    let response = ctx
        .app
        .clone()
        .oneshot(browser.post_file(
            &format!("{files_url}/{}/replace?csrf={token}", original.id),
            "score.pdf",
            "application/pdf",
            PDF_V2,
        ))
        .await
        .expect("replace runs");
    assert_eq!(response.status(), axum::http::StatusCode::SEE_OTHER);

    let (files, _) = file::list(&ctx.pool, fx.arr_id, None, 50, 0).await.unwrap();
    assert_eq!(files.len(), 1, "replace leaves exactly one live row");
    let replacement = files[0].clone();
    assert_ne!(
        replacement.id, original.id,
        "atomic replacement inserts a NEW row rather than mutating in place"
    );
    assert!(
        file::find_by_id_including_deleted(&ctx.pool, original.id)
            .await
            .unwrap()
            .expect("old row is retained")
            .deleted_at
            .is_some(),
        "the replaced row is soft-deleted, preserving history"
    );
    assert_eq!(audit_count(&ctx.pool, "file.replace").await, 1);

    let key = file::derived_key(&fx.org_slug, &fx.arr_slug, None, "score", "pdf");
    let head = storage::head_object(&ctx.state.s3, &ctx.state.config.s3_bucket, &key)
        .await
        .expect("object lives at the derived key");
    assert_eq!(
        head.size,
        PDF_V2.len() as u64,
        "the replacement bytes are what the derived key now serves"
    );

    // --- soft-delete, then restore from the "previous / deleted versions" list ---
    let (_, html) = load_page(&ctx.app, &browser, &files_url).await;
    let token = form_csrf(&html);
    let response = ctx
        .app
        .clone()
        .oneshot(browser.post_form(
            &format!("{files_url}/{}/delete", replacement.id),
            format!("csrf_token={token}"),
        ))
        .await
        .expect("delete runs");
    assert_eq!(response.status(), axum::http::StatusCode::SEE_OTHER);
    let (files, _) = file::list(&ctx.pool, fx.arr_id, None, 50, 0).await.unwrap();
    assert!(files.is_empty(), "soft-deleted file leaves the live list");
    assert_eq!(audit_count(&ctx.pool, "file.soft_delete").await, 1);

    let (_, html) = load_page(&ctx.app, &browser, &files_url).await;
    assert!(
        html.contains(&format!("{}/undelete", replacement.id)),
        "the deleted file is offered for restore"
    );
    let token = form_csrf(&html);
    let response = ctx
        .app
        .clone()
        .oneshot(browser.post_form(
            &format!("{files_url}/{}/undelete", replacement.id),
            format!("csrf_token={token}"),
        ))
        .await
        .expect("undelete runs");
    assert_eq!(response.status(), axum::http::StatusCode::SEE_OTHER);
    let (files, _) = file::list(&ctx.pool, fx.arr_id, None, 50, 0).await.unwrap();
    assert_eq!(files.len(), 1, "restore brings the file back");
    assert_eq!(audit_count(&ctx.pool, "file.undelete").await, 1);
}

#[tokio::test]
async fn voice_file_upload_lands_under_the_voice_prefix_and_a_hostile_name_cannot_escape_it() {
    let ctx = Ctx::new(200 * 1024 * 1024).await;
    let fx = seed(&ctx.state).await;
    let browser = Browser::login(&ctx.app, "arch").await;
    let files_url = format!(
        "/admin/orgs/{}/arrangements/{}/voices/{}/files",
        fx.org_id, fx.arr_id, fx.voice_id
    );

    let (status, html) = load_page(&ctx.app, &browser, &files_url).await;
    assert_eq!(status, axum::http::StatusCode::OK);
    let token = upload_csrf(&html);

    // A filename with directory components must not inject path segments into
    // the derived storage key.
    let response = ctx
        .app
        .clone()
        .oneshot(browser.post_file(
            &format!("{files_url}?csrf={token}"),
            "../../etc/passwd.pdf",
            "application/pdf",
            PDF,
        ))
        .await
        .expect("upload runs");
    assert_eq!(response.status(), axum::http::StatusCode::SEE_OTHER);

    let (files, _) = file::list(&ctx.pool, fx.arr_id, Some(fx.voice_id), 50, 0)
        .await
        .unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(
        files[0].name, "passwd",
        "directory components are stripped from the stored name"
    );

    let key = file::derived_key(
        &fx.org_slug,
        &fx.arr_slug,
        Some(&fx.voice_slug),
        "passwd",
        "pdf",
    );
    assert_eq!(
        key,
        format!(
            "orgs/{}/arrangements/{}/voices/{}/passwd.pdf",
            fx.org_slug, fx.arr_slug, fx.voice_slug
        ),
        "voice files live under the voice prefix"
    );
    storage::head_object(&ctx.state.s3, &ctx.state.config.s3_bucket, &key)
        .await
        .expect("object stored inside the voice prefix, not above it");
}

#[tokio::test]
async fn conductor_sees_the_list_read_only_and_a_musician_is_denied() {
    let ctx = Ctx::new(200 * 1024 * 1024).await;
    let fx = seed(&ctx.state).await;
    let files_url = format!("/admin/orgs/{}/arrangements/{}/files", fx.org_id, fx.arr_id);

    // Seed one file through the archivist so the conductor has a row to see.
    let archivist = Browser::login(&ctx.app, "arch").await;
    let (_, html) = load_page(&ctx.app, &archivist, &files_url).await;
    let token = upload_csrf(&html);
    ctx.app
        .clone()
        .oneshot(archivist.post_file(
            &format!("{files_url}?csrf={token}"),
            "score.pdf",
            "application/pdf",
            PDF,
        ))
        .await
        .expect("seed upload runs");

    // Conductor: reads the list, but gets no write affordances…
    let conductor = Browser::login(&ctx.app, "cond").await;
    let (status, html) = load_page(&ctx.app, &conductor, &files_url).await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert!(html.contains("read-only access"), "read-only notice shown");
    assert!(html.contains("application/pdf"), "the file row is visible");
    assert!(
        !html.contains("enctype=\"multipart/form-data\""),
        "no upload/replace form for a conductor"
    );
    assert!(
        !html.contains("/delete\""),
        "no delete button for a conductor"
    );

    // …and the write route itself refuses, not just the rendering. The token
    // is this conductor's own valid one, so the rejection is authorization —
    // not the CSRF check standing in for it.
    let token = session_csrf(&ctx.app, &conductor, &files_url).await;
    let response = ctx
        .app
        .clone()
        .oneshot(conductor.post_file(
            &format!("{files_url}?csrf={token}"),
            "sneak.pdf",
            "application/pdf",
            PDF,
        ))
        .await
        .expect("conductor upload runs");
    assert_eq!(
        response.status(),
        axum::http::StatusCode::FORBIDDEN,
        "a conductor must not be able to upload"
    );
    let (files, _) = file::list(&ctx.pool, fx.arr_id, None, 50, 0).await.unwrap();
    assert_eq!(files.len(), 1, "the conductor's upload stored nothing");

    // Plain musician: no console access to the file screens at all.
    let musician = Browser::login(&ctx.app, "mus").await;
    let (status, _) = load_page(&ctx.app, &musician, &files_url).await;
    assert_eq!(
        status,
        axum::http::StatusCode::FORBIDDEN,
        "a plain musician is denied the file screens"
    );
}

#[tokio::test]
async fn a_multipart_upload_without_the_csrf_query_token_is_rejected() {
    let ctx = Ctx::new(200 * 1024 * 1024).await;
    let fx = seed(&ctx.state).await;
    let browser = Browser::login(&ctx.app, "arch").await;
    let files_url = format!("/admin/orgs/{}/arrangements/{}/files", fx.org_id, fx.arr_id);
    // Establish the session's token (rendering the page mints it).
    let (_, html) = load_page(&ctx.app, &browser, &files_url).await;
    let good = upload_csrf(&html);

    for uri in [files_url.clone(), format!("{files_url}?csrf=not-the-token")] {
        let response = ctx
            .app
            .clone()
            .oneshot(browser.post_file(&uri, "score.pdf", "application/pdf", PDF))
            .await
            .expect("upload runs");
        assert_eq!(
            response.status(),
            axum::http::StatusCode::FORBIDDEN,
            "upload to {uri} must fail the CSRF check"
        );
    }

    let (files, _) = file::list(&ctx.pool, fx.arr_id, None, 50, 0).await.unwrap();
    assert!(files.is_empty(), "no file was stored by a rejected upload");

    // Control: the same request with the real token succeeds, so the rejections
    // above are the CSRF check and not some unrelated failure.
    let response = ctx
        .app
        .clone()
        .oneshot(browser.post_file(
            &format!("{files_url}?csrf={good}"),
            "score.pdf",
            "application/pdf",
            PDF,
        ))
        .await
        .expect("upload runs");
    assert_eq!(response.status(), axum::http::StatusCode::SEE_OTHER);

    // The query-token escape hatch exists *only* because a multipart body
    // can't carry a form field. An ordinary urlencoded form must still put the
    // token in its body — a valid token in the URL must not authorize it, so
    // admin tokens never leak into URLs (referrers, history, access logs).
    let (files, _) = file::list(&ctx.pool, fx.arr_id, None, 50, 0).await.unwrap();
    let file_id = files[0].id;
    let response = ctx
        .app
        .clone()
        .oneshot(browser.post_form(
            &format!("{files_url}/{file_id}/delete?csrf={good}"),
            String::new(),
        ))
        .await
        .expect("delete runs");
    assert_eq!(
        response.status(),
        axum::http::StatusCode::FORBIDDEN,
        "a urlencoded form must not be authorized by a query-string token"
    );
    let (files, _) = file::list(&ctx.pool, fx.arr_id, None, 50, 0).await.unwrap();
    assert_eq!(files.len(), 1, "the rejected delete changed nothing");
}

#[tokio::test]
async fn unsupported_format_and_oversize_uploads_render_friendly_errors() {
    // Cap the upload size low enough that a tiny PDF trips it, while the
    // unsupported-format probe stays under the cap (so it fails on format).
    let ctx = Ctx::new(16).await;
    let fx = seed(&ctx.state).await;
    let browser = Browser::login(&ctx.app, "arch").await;
    let files_url = format!("/admin/orgs/{}/arrangements/{}/files", fx.org_id, fx.arr_id);
    let (_, html) = load_page(&ctx.app, &browser, &files_url).await;
    let token = upload_csrf(&html);

    let response = ctx
        .app
        .clone()
        .oneshot(browser.post_file(
            &format!("{files_url}?csrf={token}"),
            "notes.txt",
            "text/plain",
            b"tiny",
        ))
        .await
        .expect("upload runs");
    assert_eq!(
        response.status(),
        axum::http::StatusCode::UNSUPPORTED_MEDIA_TYPE
    );
    let html = body_text(response).await;
    assert!(
        html.contains("not a stored format"),
        "415 page explains which formats are accepted, got: {html}"
    );

    let response = ctx
        .app
        .clone()
        .oneshot(browser.post_file(
            &format!("{files_url}?csrf={token}"),
            "score.pdf",
            "application/pdf",
            PDF,
        ))
        .await
        .expect("upload runs");
    assert_eq!(response.status(), axum::http::StatusCode::PAYLOAD_TOO_LARGE);
    let html = body_text(response).await;
    assert!(
        html.contains("too large"),
        "413 page names the limit, got: {html}"
    );

    // A rejected upload must leave neither a phantom row nor a stored object:
    // the rollback hard-deletes the row it optimistically created.
    let (live, _) = file::list(&ctx.pool, fx.arr_id, None, 50, 0).await.unwrap();
    assert!(live.is_empty(), "no live row from a failed upload");
    let (phantoms, _) = file::list_deleted(&ctx.pool, fx.arr_id, None, 50, 0)
        .await
        .unwrap();
    assert!(
        phantoms.is_empty(),
        "no restorable phantom row from a failed upload"
    );
    let key = file::derived_key(&fx.org_slug, &fx.arr_slug, None, "score", "pdf");
    assert!(
        storage::head_object(&ctx.state.s3, &ctx.state.config.s3_bucket, &key)
            .await
            .is_err(),
        "no object written for an over-limit upload"
    );
}

#[tokio::test]
async fn writes_record_the_object_key_they_touched_in_the_audit_log() {
    let ctx = Ctx::new(200 * 1024 * 1024).await;
    let fx = seed(&ctx.state).await;
    let browser = Browser::login(&ctx.app, "arch").await;
    let files_url = format!("/admin/orgs/{}/arrangements/{}/files", fx.org_id, fx.arr_id);

    upload(&ctx.app, &browser, &files_url, "score.pdf").await;

    // The audit row must name the object the write landed on: when the DB and
    // MinIO disagree later, this is the field that resolves which is stale.
    let expected_key = file::derived_key(&fx.org_slug, &fx.arr_slug, None, "score", "pdf");
    let payload = latest_audit_payload(&ctx.pool, "file.create").await;
    assert_eq!(
        payload["key"].as_str(),
        Some(expected_key.as_str()),
        "file.create payload must carry the storage key, got {payload}"
    );
    assert_eq!(payload["bytes"].as_u64(), Some(PDF.len() as u64));

    // …and the same for a replace, which writes to that same key.
    let (_, html) = load_page(&ctx.app, &browser, &files_url).await;
    let (files, _) = file::list(&ctx.pool, fx.arr_id, None, 50, 0).await.unwrap();
    let token = upload_csrf(&html);
    let response = ctx
        .app
        .clone()
        .oneshot(browser.post_file(
            &format!("{files_url}/{}/replace?csrf={token}", files[0].id),
            "score.pdf",
            "application/pdf",
            PDF_V2,
        ))
        .await
        .expect("replace runs");
    assert_eq!(response.status(), axum::http::StatusCode::SEE_OTHER);
    let payload = latest_audit_payload(&ctx.pool, "file.replace").await;
    assert_eq!(payload["key"].as_str(), Some(expected_key.as_str()));
    assert_eq!(
        payload["replaced"].as_str(),
        Some(files[0].id.to_string()).as_deref()
    );
}

#[tokio::test]
async fn a_list_longer_than_the_configured_page_says_so_instead_of_truncating_silently() {
    // The console pages at the operator's `LIED_MAX_PAGE_SIZE`, not a literal.
    let ctx = Ctx::with_page_size(200 * 1024 * 1024, 2).await;
    let fx = seed(&ctx.state).await;
    let browser = Browser::login(&ctx.app, "arch").await;
    let files_url = format!("/admin/orgs/{}/arrangements/{}/files", fx.org_id, fx.arr_id);

    for name in ["a.pdf", "b.pdf", "c.pdf"] {
        upload(&ctx.app, &browser, &files_url, name).await;
    }

    let (status, html) = load_page(&ctx.app, &browser, &files_url).await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert!(
        html.contains("Showing the first 2 of 3 files"),
        "an over-long list must disclose the truncation, got: {html}"
    );

    // Raising the ceiling shows everything — i.e. the cap really is the config
    // value and not a hard-coded number that happens to match.
    let ctx = Ctx::with_page_size(200 * 1024 * 1024, 50).await;
    let fx = seed(&ctx.state).await;
    let browser = Browser::login(&ctx.app, "arch").await;
    let files_url = format!("/admin/orgs/{}/arrangements/{}/files", fx.org_id, fx.arr_id);
    for name in ["a.pdf", "b.pdf", "c.pdf"] {
        upload(&ctx.app, &browser, &files_url, name).await;
    }
    let (_, html) = load_page(&ctx.app, &browser, &files_url).await;
    assert!(
        !html.contains("Showing the first"),
        "a list within the page size shows no truncation notice"
    );
}

#[tokio::test]
async fn the_deleted_versions_list_is_paginated_and_scoped_to_its_own_voice() {
    let ctx = Ctx::with_page_size(200 * 1024 * 1024, 2).await;
    let fx = seed(&ctx.state).await;
    let browser = Browser::login(&ctx.app, "arch").await;
    let score_url = format!("/admin/orgs/{}/arrangements/{}/files", fx.org_id, fx.arr_id);
    let voice_url = format!(
        "/admin/orgs/{}/arrangements/{}/voices/{}/files",
        fx.org_id, fx.arr_id, fx.voice_id
    );

    // Three deleted score files (the set that grows without bound in real use,
    // one row per replace) and one deleted voice file.
    for name in ["a.pdf", "b.pdf", "c.pdf"] {
        upload(&ctx.app, &browser, &score_url, name).await;
    }
    upload(&ctx.app, &browser, &voice_url, "part.pdf").await;

    let (score_files, _) = file::list(&ctx.pool, fx.arr_id, None, 50, 0).await.unwrap();
    let (voice_files, _) = file::list(&ctx.pool, fx.arr_id, Some(fx.voice_id), 50, 0)
        .await
        .unwrap();
    for f in score_files.iter().chain(voice_files.iter()) {
        let (_, html) = load_page(&ctx.app, &browser, &score_url).await;
        let token = form_csrf(&html);
        let base = if f.voice_id.is_some() {
            &voice_url
        } else {
            &score_url
        };
        let response = ctx
            .app
            .clone()
            .oneshot(browser.post_form(
                &format!("{base}/{}/delete", f.id),
                format!("csrf_token={token}"),
            ))
            .await
            .expect("delete runs");
        assert_eq!(response.status(), axum::http::StatusCode::SEE_OTHER);
    }

    let (rows, total) = file::list_deleted(&ctx.pool, fx.arr_id, None, 2, 0)
        .await
        .unwrap();
    assert_eq!(rows.len(), 2, "the query respects its limit");
    assert_eq!(total, 3, "…and reports the full count behind it");
    assert!(
        rows.iter().all(|f| f.voice_id.is_none()),
        "a voice's deleted files must not leak into the score list"
    );

    let (voice_rows, voice_total) =
        file::list_deleted(&ctx.pool, fx.arr_id, Some(fx.voice_id), 2, 0)
            .await
            .unwrap();
    assert_eq!(voice_total, 1, "the voice list holds only its own file");
    assert_eq!(voice_rows[0].name, "part");

    let (_, html) = load_page(&ctx.app, &browser, &score_url).await;
    assert!(
        html.contains("Showing the 2 most recently deleted of 3"),
        "the restore list discloses its own truncation, got: {html}"
    );
}

#[tokio::test]
async fn a_file_id_from_another_org_is_not_found() {
    let ctx = Ctx::new(200 * 1024 * 1024).await;
    let fx = seed(&ctx.state).await;
    let browser = Browser::login(&ctx.app, "arch").await;

    // A second org, with its own arrangement and file, that our archivist has
    // no membership in.
    let other_org_id = Uuid::now_v7();
    let other_slug = organization::slugify("Rival Orchestra");
    organization::create(
        &ctx.state.db,
        other_org_id,
        "Rival Orchestra",
        &other_slug,
        None,
    )
    .await
    .expect("other org");
    let other_arr = Uuid::now_v7();
    arrangement::create(
        &ctx.state.db,
        other_arr,
        other_org_id,
        "secret",
        arrangement::ArrangementFields {
            title: "Secret",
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
    .expect("other arrangement");
    let foreign_file = file::create(
        &ctx.state.db,
        Uuid::now_v7(),
        file::NewFile {
            arrangement_id: other_arr,
            voice_id: None,
            name: "secret",
            format: lied::domain::file::FileFormat::Pdf,
            mime_type: "application/pdf",
            derived_from_file_id: None,
            conversion_quality: None,
            created_by: None,
        },
        50,
    )
    .await
    .expect("foreign file");

    let files_url = format!("/admin/orgs/{}/arrangements/{}/files", fx.org_id, fx.arr_id);
    // Our own (empty) screen renders no per-row form, so take the session's
    // token from the cookie: these requests must fail on scoping, not CSRF.
    let form_token = session_csrf(&ctx.app, &browser, &files_url).await;
    let (_, html) = load_page(&ctx.app, &browser, &files_url).await;
    let upload_token = upload_csrf(&html);

    // A file id is only ever reachable through its own org's arrangement: the
    // nested-resource IDOR class this repo has been bitten by before.
    for (uri, body) in [
        (format!("{files_url}/{}/delete", foreign_file.id), Some(())),
        (
            format!("{files_url}/{}/undelete", foreign_file.id),
            Some(()),
        ),
    ] {
        let _ = body;
        let response = ctx
            .app
            .clone()
            .oneshot(browser.post_form(&uri, format!("csrf_token={form_token}")))
            .await
            .expect("request runs");
        assert_eq!(
            response.status(),
            axum::http::StatusCode::NOT_FOUND,
            "{uri} must not reach another org's file"
        );
    }
    let response = ctx
        .app
        .clone()
        .oneshot(browser.post_file(
            &format!(
                "{files_url}/{}/replace?csrf={upload_token}",
                foreign_file.id
            ),
            "score.pdf",
            "application/pdf",
            PDF,
        ))
        .await
        .expect("replace runs");
    assert_eq!(
        response.status(),
        axum::http::StatusCode::NOT_FOUND,
        "replace must not reach another org's file"
    );

    // The foreign arrangement is equally unreachable through our org's URL.
    let (status, _) = load_page(
        &ctx.app,
        &browser,
        &format!("/admin/orgs/{}/arrangements/{other_arr}/files", fx.org_id),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_replacement_of_a_different_format_is_refused() {
    let ctx = Ctx::new(200 * 1024 * 1024).await;
    let fx = seed(&ctx.state).await;
    let browser = Browser::login(&ctx.app, "arch").await;
    let files_url = format!("/admin/orgs/{}/arrangements/{}/files", fx.org_id, fx.arr_id);

    upload(&ctx.app, &browser, &files_url, "score.pdf").await;
    let (files, _) = file::list(&ctx.pool, fx.arr_id, None, 50, 0).await.unwrap();
    let original = files[0].clone();

    let (_, html) = load_page(&ctx.app, &browser, &files_url).await;
    let token = upload_csrf(&html);
    let response = ctx
        .app
        .clone()
        .oneshot(browser.post_file(
            &format!("{files_url}/{}/replace?csrf={token}", original.id),
            "score.png",
            "image/png",
            b"\x89PNG\r\n\x1a\n",
        ))
        .await
        .expect("replace runs");
    assert_eq!(
        response.status(),
        axum::http::StatusCode::CONFLICT,
        "a replacement must keep the original's format"
    );
    let html = body_text(response).await;
    assert!(html.contains("format"), "the page explains why: {html}");

    // Nothing changed: same live row, and the PDF object still holds PDF bytes.
    let (files, _) = file::list(&ctx.pool, fx.arr_id, None, 50, 0).await.unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(
        files[0].id, original.id,
        "the rejected replace kept the row"
    );
    let key = file::derived_key(&fx.org_slug, &fx.arr_slug, None, "score", "pdf");
    let head = storage::head_object(&ctx.state.s3, &ctx.state.config.s3_bucket, &key)
        .await
        .expect("the original object is untouched");
    assert_eq!(head.size, PDF.len() as u64);
}

#[tokio::test]
async fn restoring_a_file_whose_storage_slot_was_taken_is_refused() {
    let ctx = Ctx::new(200 * 1024 * 1024).await;
    let fx = seed(&ctx.state).await;
    let browser = Browser::login(&ctx.app, "arch").await;
    let files_url = format!("/admin/orgs/{}/arrangements/{}/files", fx.org_id, fx.arr_id);

    // Upload, then replace: the original row is soft-deleted and a newer row
    // now owns the derived key (whose object holds the NEW bytes).
    upload(&ctx.app, &browser, &files_url, "score.pdf").await;
    let (files, _) = file::list(&ctx.pool, fx.arr_id, None, 50, 0).await.unwrap();
    let original = files[0].clone();
    let (_, html) = load_page(&ctx.app, &browser, &files_url).await;
    let token = upload_csrf(&html);
    ctx.app
        .clone()
        .oneshot(browser.post_file(
            &format!("{files_url}/{}/replace?csrf={token}", original.id),
            "score.pdf",
            "application/pdf",
            PDF_V2,
        ))
        .await
        .expect("replace runs");

    // Free the slot so the unique index alone would allow the restore…
    let (files, _) = file::list(&ctx.pool, fx.arr_id, None, 50, 0).await.unwrap();
    let replacement = files[0].clone();
    let (_, html) = load_page(&ctx.app, &browser, &files_url).await;
    let token = form_csrf(&html);
    ctx.app
        .clone()
        .oneshot(browser.post_form(
            &format!("{files_url}/{}/delete", replacement.id),
            format!("csrf_token={token}"),
        ))
        .await
        .expect("delete runs");

    // …restoring the ORIGINAL would then serve the replacement's bytes under
    // the original's identity. Refuse it.
    let (_, html) = load_page(&ctx.app, &browser, &files_url).await;
    let token = form_csrf(&html);
    let response = ctx
        .app
        .clone()
        .oneshot(browser.post_form(
            &format!("{files_url}/{}/undelete", original.id),
            format!("csrf_token={token}"),
        ))
        .await
        .expect("undelete runs");
    assert_eq!(
        response.status(),
        axum::http::StatusCode::CONFLICT,
        "restoring a superseded file must be refused, not silently serve the wrong bytes"
    );
    let (live, _) = file::list(&ctx.pool, fx.arr_id, None, 50, 0).await.unwrap();
    assert!(live.is_empty(), "the refused restore left the row deleted");

    // The newest row in the slot is still restorable — the guard is about
    // "something newer exists", not a blanket ban.
    let (_, html) = load_page(&ctx.app, &browser, &files_url).await;
    let token = form_csrf(&html);
    let response = ctx
        .app
        .clone()
        .oneshot(browser.post_form(
            &format!("{files_url}/{}/undelete", replacement.id),
            format!("csrf_token={token}"),
        ))
        .await
        .expect("undelete runs");
    assert_eq!(response.status(), axum::http::StatusCode::SEE_OTHER);
    let (live, _) = file::list(&ctx.pool, fx.arr_id, None, 50, 0).await.unwrap();
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].id, replacement.id);
}

/// `LIED_MAX_FILES_PER_VOICE` in the console (#45): at a low configured
/// ceiling a new upload is refused with a friendly 409, a replace still
/// works, a soft-deleted file frees its place, and restoring into a full
/// voice is refused too.
#[tokio::test]
async fn a_full_voice_refuses_new_files_but_not_replacements() {
    let ctx = Ctx::with_max_files(2).await;
    let fx = seed(&ctx.state).await;
    let browser = Browser::login(&ctx.app, "arch").await;
    let files_url = format!(
        "/admin/orgs/{}/arrangements/{}/voices/{}/files",
        fx.org_id, fx.arr_id, fx.voice_id
    );
    upload(&ctx.app, &browser, &files_url, "a.pdf").await;
    upload(&ctx.app, &browser, &files_url, "b.pdf").await;

    // A third file is refused, and the page says why.
    let (_, html) = load_page(&ctx.app, &browser, &files_url).await;
    let token = upload_csrf(&html);
    let response = ctx
        .app
        .clone()
        .oneshot(browser.post_file(
            &format!("{files_url}?csrf={token}"),
            "c.pdf",
            "application/pdf",
            PDF,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::CONFLICT);
    let page = body_text(response).await;
    assert!(page.contains("maximum of 2 files"), "got: {page}");

    // Replacing one of the two still works at the ceiling.
    let (files, _) = file::list(&ctx.pool, fx.arr_id, Some(fx.voice_id), 50, 0)
        .await
        .unwrap();
    let a = files.iter().find(|f| f.name == "a").unwrap().id;
    let b = files.iter().find(|f| f.name == "b").unwrap().id;
    let response = ctx
        .app
        .clone()
        .oneshot(browser.post_file(
            &format!("{files_url}/{a}/replace?csrf={token}"),
            "a.pdf",
            "application/pdf",
            PDF_V2,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::SEE_OTHER);

    // Deleting b frees its place: soft-deleted rows do not count.
    let (_, html) = load_page(&ctx.app, &browser, &files_url).await;
    let form_token = form_csrf(&html);
    let response = ctx
        .app
        .clone()
        .oneshot(browser.post_form(
            &format!("{files_url}/{b}/delete"),
            format!("csrf_token={form_token}"),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::SEE_OTHER);
    upload(&ctx.app, &browser, &files_url, "c.pdf").await;

    // Full again: restoring b would make three.
    let response = ctx
        .app
        .clone()
        .oneshot(browser.post_form(
            &format!("{files_url}/{b}/undelete"),
            format!("csrf_token={form_token}"),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::CONFLICT);
    assert!(body_text(response).await.contains("maximum of 2 files"));
}

/// #117: the versions screen lists what is still kept and restores it. A
/// replaced file offers its versions instead of a Restore that could only be
/// refused.
#[tokio::test]
async fn the_versions_screen_restores_replaced_content() {
    let ctx = Ctx::new(200 * 1024 * 1024).await;
    storage::ensure_versioning(&ctx.state.s3, &ctx.state.config.s3_bucket, 30)
        .await
        .expect("versioning on");
    let fx = seed(&ctx.state).await;
    let browser = Browser::login(&ctx.app, "arch").await;
    let arrangement = format!("/admin/orgs/{}/arrangements/{}", fx.org_id, fx.arr_id);

    for (files_url, voice) in [
        (format!("{arrangement}/files"), None),
        (
            format!("{arrangement}/voices/{}/files", fx.voice_id),
            Some(fx.voice_id),
        ),
    ] {
        upload(&ctx.app, &browser, &files_url, "part.pdf").await;
        let live = || async {
            let (files, _) = file::list(&ctx.pool, fx.arr_id, voice, 50, 0)
                .await
                .unwrap();
            assert_eq!(files.len(), 1);
            files[0].id
        };
        let original = live().await;
        let (_, html) = load_page(&ctx.app, &browser, &files_url).await;
        let token = upload_csrf(&html);
        let response = ctx
            .app
            .clone()
            .oneshot(browser.post_file(
                &format!("{files_url}/{original}/replace?csrf={token}"),
                "part.pdf",
                "application/pdf",
                PDF_V2,
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), axum::http::StatusCode::SEE_OTHER);
        let replacement = live().await;

        let (_, html) = load_page(&ctx.app, &browser, &files_url).await;
        assert!(html.contains(&format!("{files_url}/{original}/versions")));
        assert!(!html.contains(&format!("{files_url}/{original}/undelete")));

        let versions_url = format!("{files_url}/{replacement}/versions");
        let (status, html) = load_page(&ctx.app, &browser, &versions_url).await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert!(html.contains("kept for 30 days"), "{html}");
        let restore = format!("{versions_url}/{original}/restore");
        assert!(html.contains(&restore), "{html}");
        assert!(
            !html.contains(&format!("{versions_url}/{replacement}/restore")),
            "the current file has nothing to restore"
        );
        let token = form_csrf(&html);
        let form = format!("csrf_token={token}");
        let response = ctx
            .app
            .clone()
            .oneshot(browser.post_form(&restore, form.clone()))
            .await
            .unwrap();
        assert_eq!(response.status(), axum::http::StatusCode::SEE_OTHER);
        let payload = latest_audit_payload(&ctx.pool, "file.restore_version").await;
        assert_eq!(payload["restoredFrom"], original.to_string());
        assert_eq!(payload["replaced"], replacement.to_string());
        let object = storage::get_object(
            &ctx.state.s3,
            &ctx.state.config.s3_bucket,
            payload["key"].as_str().unwrap(),
            None,
        )
        .await
        .unwrap();
        let bytes = object.body.collect().await.unwrap().into_bytes();
        assert_eq!(bytes, PDF);

        // Conductors read the files, but do not bring content back.
        let conductor = Browser::login(&ctx.app, "cond").await;
        let (status, _) = load_page(&ctx.app, &conductor, &versions_url).await;
        assert_eq!(status, axum::http::StatusCode::FORBIDDEN);
        let token = session_csrf(&ctx.app, &conductor, &files_url).await;
        let response = ctx
            .app
            .clone()
            .oneshot(conductor.post_form(&restore, format!("csrf_token={token}")))
            .await
            .unwrap();
        assert_eq!(response.status(), axum::http::StatusCode::FORBIDDEN);
    }
}
