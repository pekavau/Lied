//! The `/v1` query-string contract (#126), checked against the served router
//! for **every** operation in the OpenAPI document: a query parameter the
//! operation does not declare is a `400 validation-failed` naming it — a
//! typo, a filter the endpoint does not offer, a `sort` on a list without
//! one. Before #126 these were silently ignored on every endpoint without an
//! allowlist (`?filter[family]=brass` on `/v1/instruments` returned all 177).
//!
//! The rule is enforced by `routes::query_contract` before authentication
//! and before the handler, so this test needs no database rows: ids are
//! random and the caller is anonymous. The pool is lazy and never connects.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use lied::auth;
use lied::config::{AppConfig, Secret};
use lied::routes::openapi::ApiDoc;
use lied::state::AppState;
use tower::ServiceExt;
use utoipa::openapi::path::{Operation, ParameterIn, PathItem};
use utoipa::OpenApi;
use utoipa_axum::router::OpenApiRouter;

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
        jwt_signing_key: Secret::from("test-signing-key-material-for-query-contract".to_string()),
        jwt_lifetime_days: 30,
        max_upload_bytes: 1024,
        max_request_bytes: 256 * 1024,
        max_files_per_voice: 1,
        max_arrangements_per_org: None,
        max_page_size: 200,
        default_page_size: 50,
        ratelimit_auth_per_min: 1_000_000,
        ratelimit_anon_per_min: 1_000_000,
        ratelimit_login_per_min: 1_000_000,
        metrics_enabled: false,
        docs_enabled: true,
        tracing_pretty: false,
        secure_cookies: false,
    }
}

fn app() -> axum::Router {
    let config = test_config();
    let jwt_keyring = Arc::new(auth::jwt::Keyring::from_single_key(
        config.jwt_signing_key.expose(),
        config.jwt_lifetime_days,
    ));
    let s3_config = aws_sdk_s3::config::Builder::new()
        .behavior_version(aws_sdk_s3::config::BehaviorVersion::latest())
        .region(aws_sdk_s3::config::Region::new(config.s3_region.clone()))
        .endpoint_url(&config.s3_endpoint)
        .credentials_provider(aws_sdk_s3::config::Credentials::new(
            "test",
            "test",
            None,
            None,
            "lied-test",
        ))
        .force_path_style(true)
        .build();
    let pool = sqlx::postgres::PgPoolOptions::new()
        .connect_lazy("postgres://unused:unused@127.0.0.1:1/unused")
        .expect("a lazy pool never connects");
    lied::routes::build_router(AppState {
        config: Arc::new(config),
        db: pool,
        s3: aws_sdk_s3::Client::from_conf(s3_config),
        metrics: None,
        jwt_keyring,
    })
}

fn spec() -> utoipa::openapi::OpenApi {
    let (_, api) = OpenApiRouter::<AppState>::with_openapi(ApiDoc::openapi())
        .nest("/v1", lied::routes::v1::api_router(10))
        .split_for_parts();
    api
}

fn operations(item: &PathItem) -> Vec<(&'static str, &Operation)> {
    [
        ("GET", &item.get),
        ("PUT", &item.put),
        ("POST", &item.post),
        ("DELETE", &item.delete),
        ("PATCH", &item.patch),
    ]
    .into_iter()
    .filter_map(|(method, op)| op.as_ref().map(|op| (method, op)))
    .collect()
}

fn declared_query(op: &Operation) -> Vec<String> {
    op.parameters
        .iter()
        .flatten()
        .filter(|p| matches!(p.parameter_in, ParameterIn::Query))
        .map(|p| p.name.clone())
        .collect()
}

/// `/v1/orgs/{orgId}` → `/v1/orgs/<uuid>`.
fn concrete(path: &str) -> String {
    path.split('/')
        .map(|segment| {
            if segment.starts_with('{') {
                uuid::Uuid::now_v7().to_string()
            } else {
                segment.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// Send `method path?query` and return the status and the `errors` keys of a
/// Problem Details body (empty when there is none).
async fn send(app: &axum::Router, method: &str, uri: &str) -> (StatusCode, serde_json::Value) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(uri)
                .header("content-type", "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let json = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, json)
}

#[tokio::test]
async fn every_operation_refuses_query_parameters_it_does_not_declare() {
    let app = app();
    let api = spec();
    let mut failures = Vec::new();
    let mut checked = 0;

    for (path, item) in &api.paths.paths {
        for (method, op) in operations(item) {
            let declared = declared_query(op);
            let mut probes = vec!["limt", "filter[nope]"];
            if !declared.iter().any(|d| d == "sort") {
                probes.push("sort");
            }
            if !declared.iter().any(|d| d.starts_with("filter[")) {
                // A list with no filters must not take one it might plausibly
                // be asked for.
                probes.push("filter[format]");
            }
            for key in probes {
                checked += 1;
                let encoded = key.replace('[', "%5B").replace(']', "%5D");
                let uri = format!("{}?{encoded}=x", concrete(path));
                let (status, body) = send(&app, method, &uri).await;
                let named = body["errors"].get(key).is_some();
                if status != StatusCode::BAD_REQUEST
                    || body["type"] != "https://lied/errors/validation-failed"
                    || !named
                {
                    failures.push(format!("{method} {path} ?{key} → {status} {body}"));
                }
            }
        }
    }

    assert!(checked > 100, "probed only {checked} cases");
    assert!(
        failures.is_empty(),
        "undeclared query parameters not refused:\n{}",
        failures.join("\n")
    );
}

#[tokio::test]
async fn the_refusal_says_what_the_operation_takes() {
    let app = app();
    let (status, body) = send(&app, "GET", "/v1/works?limt=1&filter%5Bnope%5D=2").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let message = body["errors"]["limt"][0].as_str().unwrap_or_default();
    assert!(
        message.contains("limit") && message.contains("filter[title]"),
        "{body}"
    );
    assert!(body["errors"].get("filter[nope]").is_some(), "{body}");

    let (status, body) = send(&app, "GET", "/v1/me?x=1").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let message = body["errors"]["x"][0].as_str().unwrap_or_default();
    assert!(message.contains("takes no query parameters"), "{body}");
}

#[tokio::test]
async fn declared_parameters_and_an_empty_query_pass_through() {
    let app = app();
    // Declared keys (encoded or not) reach authentication, which refuses the
    // anonymous caller: the contract let them through.
    for uri in [
        "/v1/works?limit=5&filter%5Btitle%5D=a&sort=title",
        "/v1/works?filter[composer]=b",
        "/v1/works?",
        "/v1/me",
    ] {
        let (status, body) = send(&app, "GET", uri).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{uri}: {body}");
    }
}

/// #157: what an app asks before anybody typed a password. The names are the
/// contract: one that is gone would take a feature away from installed apps.
#[tokio::test]
async fn the_root_lists_the_features_without_a_login() {
    let app = app();
    let (status, body) = send(&app, "GET", "/v1").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        serde_json::json!({
            "apiVersion": "v1",
            "features": ["deviceTokens", "partsRevision"],
        })
    );
}
