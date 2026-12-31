//! CI gate: the fully-populated OpenAPI document (assembled by
//! `OpenApiRouter::split_for_parts()` in `routes/mod.rs`) must obey the API
//! guidelines (`docs/api-guidelines.md`). This test enforces the mechanical,
//! machine-checkable subset:
//!
//! - **Completeness.** The set of documented `/v1` paths equals the
//!   canonical `EXPECTED_PATHS` list exactly — a new endpoint or a typo in a
//!   `#[utoipa::path(path = …)]` annotation fails until the list is updated
//!   (a deliberate review checkpoint). No `/v1` route may bypass the OpenAPI
//!   registration via a bare `.route(...)`.
//! - **Documentation.** Every operation has a non-empty summary and at
//!   least one `2xx` response.
//! - **Auth.** Every operation declares a `bearer`-or-`session` security
//!   requirement, or explicitly declares none; only `ANONYMOUS_OPERATIONS`
//!   may admit a caller with no credentials.
//! - **Error model.** Every *authenticated* operation carries the
//!   `CommonErrors` triple (401/429/500); every `If-Match`-guarded operation
//!   (every `PATCH`, and the guarded DELETEs) declares the required header,
//!   `412` and `428`; every `4xx`/`5xx` response body is the shared RFC 7807
//!   `ProblemDetails` schema.
//! - **Strict input.** Every paginated list takes `sort`; every JSON request
//!   body refuses unknown fields. (That the query string refuses undeclared
//!   parameters is checked against the served router in
//!   `tests/query_contract.rs`.)
//! - **Casing.** Every component-schema property name is `camelCase`
//!   (no snake_case leaking to the wire).
//!
//! This is a pure unit test — no database or MinIO required. It builds the
//! `/v1` tree from `v1::api_router` (the same source `build_router` uses in
//! production, minus the session layer, which does not affect the spec) so the
//! documented spec is exactly the served spec.

use lied::routes::openapi::ApiDoc;
use lied::state::AppState;
use serde_json::Value;
use utoipa::openapi::path::Operation;
use utoipa::OpenApi;
use utoipa_axum::router::OpenApiRouter;

/// Build the OpenAPI document exactly as `build_router` does, but without
/// standing up a real `AppState` — we need only the schema half of
/// `split_for_parts`. `api_router` registers every `/v1` route with no
/// state-dependent middleware, so the login-rate-limit argument is irrelevant
/// to the emitted paths.
fn build_openapi() -> utoipa::openapi::OpenApi {
    let (_, api) = OpenApiRouter::<AppState>::with_openapi(ApiDoc::openapi())
        .nest("/v1", lied::routes::v1::api_router(10))
        .split_for_parts();
    api
}

/// The same document as JSON, for tests that walk the spec structurally
/// (properties, response bodies) without wrestling utoipa's internal types.
fn build_openapi_json() -> Value {
    serde_json::to_value(build_openapi()).expect("OpenAPI document serializes to JSON")
}

/// Collect all (method_label, &Operation) pairs from a PathItem.
fn path_item_ops(item: &utoipa::openapi::path::PathItem) -> Vec<(&'static str, &Operation)> {
    let mut ops = Vec::new();
    if let Some(op) = &item.get {
        ops.push(("GET", op));
    }
    if let Some(op) = &item.put {
        ops.push(("PUT", op));
    }
    if let Some(op) = &item.post {
        ops.push(("POST", op));
    }
    if let Some(op) = &item.delete {
        ops.push(("DELETE", op));
    }
    if let Some(op) = &item.patch {
        ops.push(("PATCH", op));
    }
    if let Some(op) = &item.head {
        ops.push(("HEAD", op));
    }
    if let Some(op) = &item.options {
        ops.push(("OPTIONS", op));
    }
    if let Some(op) = &item.trace {
        ops.push(("TRACE", op));
    }
    ops
}

/// Every path we expect to find in the OpenAPI document — the canonical `/v1`
/// surface. The equality test below asserts the spec matches this set *exactly*
/// (both directions), so this list is the reviewed contract: adding, removing,
/// or renaming an endpoint forces a conscious edit here. If a reader app may use
/// a new one, it also needs a `Feature` (`docs/api-guidelines.md`, section 8).
///
/// Path parameter names come from the `#[utoipa::path(path = "...")]`
/// annotations in each route module; the axum extractor names are irrelevant
/// for the spec.
const EXPECTED_PATHS: &[&str] = &[
    // Meta / auth / instruments (v1.rs top level)
    "/v1",
    "/v1/instruments",
    "/v1/tokens",
    "/v1/app-passwords",
    "/v1/app-passwords/{appPasswordId}",
    // The caller (routes/me.rs)
    "/v1/me",
    "/v1/me/parts",
    // Orgs
    "/v1/orgs",
    "/v1/orgs/{orgId}",
    // Users (admin — system-scoped)
    "/v1/users",
    "/v1/users/{userId}",
    // Members
    "/v1/orgs/{orgId}/members",
    "/v1/orgs/{orgId}/members/{memberId}",
    // Works (instance-wide)
    "/v1/works",
    "/v1/works/{workId}",
    // Arrangements
    "/v1/orgs/{orgId}/arrangements",
    "/v1/orgs/{orgId}/arrangements/{arrangementId}",
    "/v1/orgs/{orgId}/arrangements/{arrangementId}/undelete",
    // Voices
    "/v1/orgs/{orgId}/arrangements/{arrangementId}/voices",
    "/v1/orgs/{orgId}/arrangements/{arrangementId}/voices/{voiceId}",
    "/v1/orgs/{orgId}/arrangements/{arrangementId}/voices/{voiceId}/undelete",
    // Tags (org-level)
    "/v1/orgs/{orgId}/tags",
    "/v1/orgs/{orgId}/tags/{tagId}",
    "/v1/orgs/{orgId}/tags/{tagId}/undelete",
    // Arrangement-tag join
    "/v1/orgs/{orgId}/arrangements/{arrangementId}/tags",
    "/v1/orgs/{orgId}/arrangements/{arrangementId}/tags/{tagId}",
    // Full-score files
    "/v1/orgs/{orgId}/arrangements/{arrangementId}/files",
    "/v1/orgs/{orgId}/arrangements/{arrangementId}/files/{fileId}",
    "/v1/orgs/{orgId}/arrangements/{arrangementId}/files/{fileId}/versions",
    "/v1/orgs/{orgId}/arrangements/{arrangementId}/files/{fileId}/versions/{versionId}",
    "/v1/orgs/{orgId}/arrangements/{arrangementId}/files/{fileId}/versions/{versionId}/restore",
    // Voice files
    "/v1/orgs/{orgId}/arrangements/{arrangementId}/voices/{voiceId}/files",
    "/v1/orgs/{orgId}/arrangements/{arrangementId}/voices/{voiceId}/files/{fileId}",
    "/v1/orgs/{orgId}/arrangements/{arrangementId}/voices/{voiceId}/files/{fileId}/versions",
    "/v1/orgs/{orgId}/arrangements/{arrangementId}/voices/{voiceId}/files/{fileId}/versions/{versionId}",
    "/v1/orgs/{orgId}/arrangements/{arrangementId}/voices/{voiceId}/files/{fileId}/versions/{versionId}/restore",
    // Collections
    "/v1/orgs/{orgId}/collections",
    "/v1/orgs/{orgId}/collections/{collectionId}",
    "/v1/orgs/{orgId}/collections/{collectionId}/undelete",
    "/v1/orgs/{orgId}/collections/{collectionId}/reorder",
    "/v1/orgs/{orgId}/collections/{collectionId}/renumber",
    "/v1/orgs/{orgId}/collections/{collectionId}/renumber/preview",
    "/v1/orgs/{orgId}/collections/{collectionId}/label-choices",
    // Collection sections (issue #103)
    "/v1/orgs/{orgId}/collections/{collectionId}/sections",
    "/v1/orgs/{orgId}/collections/{collectionId}/sections/{sectionId}",
    // Collection items
    "/v1/orgs/{orgId}/collections/{collectionId}/items",
    "/v1/orgs/{orgId}/collections/{collectionId}/coverage",
    "/v1/orgs/{orgId}/collections/{collectionId}/items/{itemId}",
    "/v1/orgs/{orgId}/collections/{collectionId}/items/{itemId}/undelete",
    "/v1/orgs/{orgId}/collections/{collectionId}/items/{itemId}/swap",
    // Part assignments
    "/v1/orgs/{orgId}/collections/{collectionId}/items/{itemId}/assignments",
    "/v1/orgs/{orgId}/collections/{collectionId}/items/{itemId}/assignments/{assignmentId}",
    "/v1/orgs/{orgId}/collections/{collectionId}/bulk-assignments",
    "/v1/orgs/{orgId}/collections/{collectionId}/bulk-assignments/preview",
    // Global annotations
    "/v1/orgs/{orgId}/arrangements/{arrangementId}/annotations",
    "/v1/orgs/{orgId}/arrangements/{arrangementId}/annotations/{annotationId}",
];

/// Completeness: the documented path set equals `EXPECTED_PATHS` exactly.
/// Reports both missing (expected but absent) and unexpected (present but not
/// listed) so a drift in either direction fails loudly.
#[test]
fn path_set_matches_expected_exactly() {
    let api = build_openapi();
    let actual: std::collections::BTreeSet<&str> =
        api.paths.paths.keys().map(String::as_str).collect();
    let expected: std::collections::BTreeSet<&str> = EXPECTED_PATHS.iter().copied().collect();

    let missing: Vec<&str> = expected.difference(&actual).copied().collect();
    let unexpected: Vec<&str> = actual.difference(&expected).copied().collect();

    assert!(
        missing.is_empty() && unexpected.is_empty(),
        "OpenAPI path set does not match EXPECTED_PATHS.\n\
         Missing (in EXPECTED_PATHS, absent from spec):\n  {}\n\
         Unexpected (in spec, not in EXPECTED_PATHS):\n  {}",
        if missing.is_empty() {
            "(none)".to_string()
        } else {
            missing.join("\n  ")
        },
        if unexpected.is_empty() {
            "(none)".to_string()
        } else {
            unexpected.join("\n  ")
        },
    );
}

/// No `/v1` route may be wired with a bare `.route(...)`, which registers
/// the handler with axum but *not* with the OpenAPI document — the one hole
/// `split_for_parts` cannot reveal (axum's `Router` is not introspectable).
/// Every endpoint must go through the `routes!` macro. This guards the escape
/// hatch, which no `/v1` route uses.
#[test]
fn no_v1_route_bypasses_openapi_registration() {
    let manifest = env!("CARGO_MANIFEST_DIR");
    let routes_dir = format!("{manifest}/src/routes");

    // The non-`/v1` route trees legitimately use bare `.route(` — they are
    // plain `axum::Router`s, not `OpenApiRouter`s: the infra/admin/webdav trees
    // (`admin` is a subdirectory, skipped by the `.rs` filter), plus the module
    // root and the OpenAPI base doc. *Every other* `.rs` file under
    // `src/routes/` composes the `/v1` tree, so a newly added `/v1` module is
    // covered by this lint automatically without editing the test.
    let non_v1 = ["mod.rs", "openapi.rs", "infra.rs", "webdav.rs"];

    let mut offenders = Vec::new();
    for entry in std::fs::read_dir(&routes_dir).expect("routes dir readable") {
        let entry = entry.expect("dir entry");
        let file_name = entry.file_name();
        let name = file_name.to_string_lossy();
        if !name.ends_with(".rs") || non_v1.contains(&name.as_ref()) {
            continue;
        }
        let src = std::fs::read_to_string(entry.path()).expect("route module readable");
        for (n, line) in src.lines().enumerate() {
            // Ignore comment lines so doc-comments mentioning `.route(` don't
            // trip the lint. `.routes(`, `.route_layer(`, `.route_service(`
            // are all fine — only the bare `.route(` bypass is forbidden.
            let code = line.split("//").next().unwrap_or("");
            if code.contains(".route(") {
                offenders.push(format!("{name}:{}: {}", n + 1, line.trim()));
            }
        }
    }

    assert!(
        offenders.is_empty(),
        "`/v1` route(s) bypass OpenAPI registration via bare `.route(` \
         (use the `routes!` macro instead):\n{}",
        offenders.join("\n")
    );
}

#[test]
fn every_operation_has_a_non_empty_summary() {
    let api = build_openapi();

    let mut violations = Vec::new();
    for (path, item) in &api.paths.paths {
        for (method, op) in path_item_ops(item) {
            if op.summary.as_deref().unwrap_or("").trim().is_empty() {
                violations.push(format!("{method} {path}"));
            }
        }
    }

    assert!(
        violations.is_empty(),
        "Operations with empty summary:\n{}",
        violations.join("\n")
    );
}

#[test]
fn every_operation_has_at_least_one_2xx_response() {
    let api = build_openapi();

    let mut violations = Vec::new();
    for (path, item) in &api.paths.paths {
        for (method, op) in path_item_ops(item) {
            let has_2xx = op
                .responses
                .responses
                .keys()
                .any(|code| code.starts_with('2'));
            if !has_2xx {
                violations.push(format!("{method} {path}"));
            }
        }
    }

    assert!(
        violations.is_empty(),
        "Operations without a 2xx response:\n{}",
        violations.join("\n")
    );
}

/// Does an operation's `security` require one of our known schemes? An
/// authenticated operation lists `bearer`/`session`; an unauthenticated one
/// declares `security()` (an empty requirement list) so the UI shows no lock.
fn operation_is_authenticated(op: &Operation) -> bool {
    let known_schemes = ["bearer", "session"];
    op.security.as_deref().unwrap_or(&[]).iter().any(|req| {
        // SecurityRequirement.value is private; serialize to inspect keys.
        let v = serde_json::to_value(req).unwrap_or_default();
        v.as_object()
            .map(|obj| obj.keys().any(|k| known_schemes.contains(&k.as_str())))
            .unwrap_or(false)
    })
}

/// Does an operation admit anonymous callers? Either it declares no
/// requirement at all (`security()`, or none), or one of its alternatives is
/// the empty requirement `{}` (`security((), …)`: "or no auth").
fn operation_allows_anonymous(op: &Operation) -> bool {
    match op.security.as_deref() {
        None | Some([]) => true,
        Some(reqs) => reqs.iter().any(|req| {
            serde_json::to_value(req)
                .ok()
                .and_then(|v| v.as_object().map(serde_json::Map::is_empty))
                .unwrap_or(false)
        }),
    }
}

/// The operations a caller may reach without a session or bearer token: the
/// API root, and token minting (which also takes credentials in the body).
const ANONYMOUS_OPERATIONS: &[(&str, &str)] = &[("GET", "/v1"), ("POST", "/v1/tokens")];

#[test]
fn only_allowlisted_operations_admit_anonymous_callers() {
    let api = build_openapi();

    let mut violations = Vec::new();
    for (path, item) in &api.paths.paths {
        for (method, op) in path_item_ops(item) {
            if operation_allows_anonymous(op)
                && !ANONYMOUS_OPERATIONS.contains(&(method, path.as_str()))
            {
                violations.push(format!("{method} {path}"));
            }
        }
    }

    assert!(
        violations.is_empty(),
        "Operations admitting anonymous callers but not in ANONYMOUS_OPERATIONS:\n{}",
        violations.join("\n")
    );
}

#[test]
fn security_requirements_declare_bearer_or_session_or_none() {
    let api = build_openapi();

    // Only the API root declares no scheme at all; everything else (token
    // minting included, which also accepts a session) names bearer/session.
    let public: std::collections::BTreeSet<(&str, &str)> = [("GET", "/v1")].into_iter().collect();

    let mut violations = Vec::new();
    for (path, item) in &api.paths.paths {
        for (method, op) in path_item_ops(item) {
            if public.contains(&(method, path.as_str())) {
                continue;
            }
            if !operation_is_authenticated(op) {
                violations.push(format!("{method} {path}"));
            }
        }
    }

    assert!(
        violations.is_empty(),
        "Authenticated operations missing a bearer/session security requirement:\n{}",
        violations.join("\n")
    );
}

/// Every authenticated operation can emit the `CommonErrors` triple, so its
/// documented responses must include 401, 429, and 500. Public endpoints are
/// exempt from 401 (they have no auth to fail).
#[test]
fn authenticated_operations_declare_common_errors() {
    let api = build_openapi();

    let mut violations = Vec::new();
    for (path, item) in &api.paths.paths {
        for (method, op) in path_item_ops(item) {
            if !operation_is_authenticated(op) {
                continue;
            }
            let codes: std::collections::BTreeSet<&str> =
                op.responses.responses.keys().map(String::as_str).collect();
            let missing: Vec<&str> = ["401", "429", "500"]
                .into_iter()
                .filter(|c| !codes.contains(c))
                .collect();
            if !missing.is_empty() {
                violations.push(format!("{method} {path} — missing {}", missing.join(", ")));
            }
        }
    }

    assert!(
        violations.is_empty(),
        "Authenticated operations missing CommonErrors codes:\n{}",
        violations.join("\n")
    );
}

/// The `If-Match` gate is documented as one unit (#126). An operation is
/// *guarded* when it declares an `If-Match` header parameter; then:
///
/// - the header is `required` (PATCH/PUT/DELETE MUST send it);
/// - it declares both `412` (stale or malformed) and `428` (missing);
/// - and conversely, only a guarded operation declares `412` or `428`.
///
/// Every `PATCH` is guarded. Which DELETEs are is per endpoint (a tag
/// detach, a file delete and an app-password revoke are deliberately not:
/// see their handlers), so DELETE is held to the rule above, not to "always".
#[test]
fn if_match_guards_declare_the_header_and_412_and_428() {
    let api = build_openapi();

    let mut violations = Vec::new();
    for (path, item) in &api.paths.paths {
        for (method, op) in path_item_ops(item) {
            let if_match = op.parameters.iter().flatten().find(|p| {
                matches!(p.parameter_in, utoipa::openapi::path::ParameterIn::Header)
                    && p.name.eq_ignore_ascii_case("If-Match")
            });
            let codes = &op.responses.responses;
            let has = |code: &str| codes.keys().any(|c| c == code);
            match if_match {
                Some(param) => {
                    if !matches!(param.required, utoipa::openapi::Required::True) {
                        violations.push(format!("{method} {path}: If-Match is not required"));
                    }
                    if !has("412") || !has("428") {
                        violations.push(format!(
                            "{method} {path}: guarded, but not both 412 and 428"
                        ));
                    }
                }
                None => {
                    if method == "PATCH" {
                        violations.push(format!("PATCH {path}: no If-Match header parameter"));
                    }
                    if has("412") || has("428") {
                        violations.push(format!(
                            "{method} {path}: declares 412/428 but no If-Match header parameter"
                        ));
                    }
                }
            }
        }
    }

    assert!(
        violations.is_empty(),
        "If-Match convention violations:\n{}",
        violations.join("\n")
    );
}

/// Every paginated list (it takes `limit`) also takes `sort` (#126): a list
/// without an order the client can choose is a list the musician client
/// cannot present the way it needs.
#[test]
fn every_paginated_list_takes_a_sort() {
    let api = build_openapi();
    let mut violations = Vec::new();
    for (path, item) in &api.paths.paths {
        let Some(op) = &item.get else { continue };
        let names: Vec<&str> = op
            .parameters
            .iter()
            .flatten()
            .filter(|p| matches!(p.parameter_in, utoipa::openapi::path::ParameterIn::Query))
            .map(|p| p.name.as_str())
            .collect();
        if names.contains(&"limit") && !names.contains(&"sort") {
            violations.push(format!("GET {path}"));
        }
    }
    assert!(
        violations.is_empty(),
        "paginated lists without a `sort` parameter:\n{}",
        violations.join("\n")
    );
}

/// Every JSON request body refuses unknown fields (`deny_unknown_fields`),
/// which the spec shows as `additionalProperties: false` (#126): a typo in a
/// body is a 400, never silently dropped — the same rule the query string
/// follows (`tests/query_contract.rs`).
#[test]
fn every_json_request_body_refuses_unknown_fields() {
    let json = build_openapi_json();
    let schemas = &json["components"]["schemas"];
    let mut violations = Vec::new();
    let mut checked = 0;
    for (path, item) in json["paths"].as_object().expect("paths object") {
        for (method, op) in item.as_object().expect("path item object") {
            let Some(schema) = op["requestBody"]["content"]["application/json"].get("schema")
            else {
                continue;
            };
            // An optional body is `oneOf: [null, $ref]`; check each object.
            let variants: Vec<&Value> = match schema["oneOf"].as_array() {
                Some(variants) => variants.iter().filter(|v| v["type"] != "null").collect(),
                None => vec![schema],
            };
            for variant in variants {
                let resolved = match variant["$ref"].as_str() {
                    Some(reference) => {
                        let name = reference.rsplit('/').next().unwrap_or_default();
                        &schemas[name]
                    }
                    None => variant,
                };
                checked += 1;
                if resolved["additionalProperties"] != Value::Bool(false) {
                    violations.push(format!("{} {path}", method.to_uppercase()));
                }
            }
        }
    }
    assert!(checked > 20, "only {checked} JSON request bodies found");
    assert!(
        violations.is_empty(),
        "JSON request bodies that accept unknown fields:\n{}",
        violations.join("\n")
    );
}

/// Every `4xx`/`5xx` response body is the shared RFC 7807 `ProblemDetails`
/// schema (referenced via `$ref`), never a bespoke error shape.
#[test]
fn error_responses_use_problem_details_schema() {
    let json = build_openapi_json();
    let paths = json["paths"].as_object().expect("paths object");

    let mut violations = Vec::new();
    for (path, item) in paths {
        let methods = item.as_object().expect("path item object");
        for (method, op) in methods {
            // Skip non-operation keys on a PathItem (parameters, summary, …).
            let Some(responses) = op.get("responses").and_then(Value::as_object) else {
                continue;
            };
            for (status, resp) in responses {
                if !(status.starts_with('4') || status.starts_with('5')) {
                    continue;
                }
                // Find any content schema and confirm it $refs ProblemDetails.
                let refs_problem_details = resp
                    .get("content")
                    .and_then(Value::as_object)
                    .map(|content| {
                        content.values().any(|media| {
                            media["schema"]["$ref"]
                                .as_str()
                                .map(|r| r.ends_with("/ProblemDetails"))
                                .unwrap_or(false)
                        })
                    })
                    .unwrap_or(false);
                if !refs_problem_details {
                    violations.push(format!("{} {path} → {status}", method.to_uppercase()));
                }
            }
        }
    }

    assert!(
        violations.is_empty(),
        "Error responses whose body is not the ProblemDetails schema:\n{}",
        violations.join("\n")
    );
}

/// Wire JSON is `camelCase`. Every property name in every component schema
/// must be free of underscores (the snake_case tell). Catches a DTO field that
/// forgot `#[serde(rename_all = "camelCase")]` / `ToSchema` alignment.
#[test]
fn schema_properties_are_camel_case() {
    let json = build_openapi_json();
    let schemas = json["components"]["schemas"]
        .as_object()
        .expect("components.schemas object");

    let mut violations = Vec::new();
    for (schema_name, schema) in schemas {
        let Some(props) = schema.get("properties").and_then(Value::as_object) else {
            continue;
        };
        for prop in props.keys() {
            if prop.contains('_') {
                violations.push(format!("{schema_name}.{prop}"));
            }
        }
    }

    assert!(
        violations.is_empty(),
        "Schema properties that are not camelCase (contain '_'):\n{}",
        violations.join("\n")
    );
}

#[test]
fn openapi_document_has_expected_resource_tags() {
    let api = build_openapi();
    let tags: Vec<&str> = api
        .tags
        .as_deref()
        .unwrap_or_default()
        .iter()
        .map(|t| t.name.as_str())
        .collect();

    for expected_tag in [
        "works",
        "arrangements",
        "voices",
        "tags",
        "files",
        "organizations",
        "members",
    ] {
        assert!(
            tags.contains(&expected_tag),
            "Missing expected tag '{expected_tag}' in OpenAPI document tags"
        );
    }
}

/// Issue #23: every `PATCH` is a partial update, so no `PATCH` request body
/// may declare a required property — a client must be able to send one field.
#[test]
fn patch_request_bodies_have_no_required_fields() {
    let json = build_openapi_json();
    let schemas = &json["components"]["schemas"];
    let mut patch_bodies = 0;
    let mut violations = Vec::new();
    for (path, item) in json["paths"].as_object().expect("paths object") {
        let Some(schema) = item
            .get("patch")
            .and_then(|op| op.pointer("/requestBody/content/application~1json/schema"))
        else {
            continue;
        };
        patch_bodies += 1;
        let resolved = match schema.get("$ref").and_then(Value::as_str) {
            Some(reference) => {
                let name = reference.rsplit('/').next().unwrap_or_default();
                &schemas[name]
            }
            None => schema,
        };
        if let Some(required) = resolved.get("required").and_then(Value::as_array) {
            if !required.is_empty() {
                violations.push(format!("PATCH {path} requires {required:?}"));
            }
        }
    }

    assert!(patch_bodies >= 10, "found only {patch_bodies} PATCH bodies");
    assert!(
        violations.is_empty(),
        "PATCH bodies with required fields:\n{}",
        violations.join("\n")
    );
}

/// Issue #62: a JSON body can be refused before the handler runs — 400
/// (malformed, wrong shape), 413 (too large), 415 (not JSON) — so every
/// operation that takes one must declare all three.
#[test]
fn operations_with_a_json_body_declare_its_rejections() {
    let json = build_openapi_json();
    let mut violations = Vec::new();
    for (path, item) in json["paths"].as_object().expect("paths object") {
        for (method, op) in item.as_object().expect("path item") {
            if op
                .pointer("/requestBody/content/application~1json")
                .is_none()
            {
                continue;
            }
            for status in ["400", "413", "415"] {
                if op.pointer(&format!("/responses/{status}")).is_none() {
                    violations.push(format!("{} {path} lacks {status}", method.to_uppercase()));
                }
            }
        }
    }
    assert!(
        violations.is_empty(),
        "Operations taking a JSON body that miss a rejection status:\n{}",
        violations.join("\n")
    );
}

/// Issue #66: a malformed path or query parameter is a 400 Problem Details,
/// so every operation that takes one must declare a 400.
#[test]
fn operations_with_parameters_declare_400() {
    let json = build_openapi_json();
    let mut violations = Vec::new();
    for (path, item) in json["paths"].as_object().expect("paths object") {
        for (method, op) in item.as_object().expect("path item") {
            let takes_parameters = op["parameters"].as_array().is_some_and(|params| {
                params
                    .iter()
                    .any(|p| p["in"] == "path" || p["in"] == "query")
            });
            if takes_parameters && op.pointer("/responses/400").is_none() {
                violations.push(format!("{} {path}", method.to_uppercase()));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "Operations with path/query parameters but no declared 400:\n{}",
        violations.join("\n")
    );
}

/// Every `/v1` path parameter is a UUID. `routes::params::ApiPath` relies on
/// it: when a path value fails inside its own `Deserialize` (which is how a
/// bad `Uuid` fails), axum reports neither key nor position, and the
/// extractor names the first segment that is not a UUID. A route with a
/// non-UUID path parameter (a slug, an enum) must teach `ApiPath` how to
/// name it — this test is the reminder.
#[test]
fn every_path_parameter_is_a_uuid() {
    let json = build_openapi_json();
    let mut violations = Vec::new();
    for (path, item) in json["paths"].as_object().expect("paths object") {
        for (method, op) in item.as_object().expect("path item") {
            for param in op["parameters"].as_array().into_iter().flatten() {
                if param["in"] == "path" && param["schema"]["format"] != "uuid" {
                    violations.push(format!(
                        "{} {path}: {{{}}} is {}",
                        method.to_uppercase(),
                        param["name"].as_str().unwrap_or("?"),
                        param["schema"]
                    ));
                }
            }
        }
    }
    assert!(
        violations.is_empty(),
        "Path parameters that are not UUIDs (see routes::params::path_error):\n{}",
        violations.join("\n")
    );
}

/// Issue #71: a list operation documents exactly the sort and filter fields
/// its allowlist accepts, and names the default sort. The descriptions are
/// prose, so without this they drifted (`created_at` documented, only
/// `createdAt` accepted).
#[test]
fn sort_and_filter_docs_match_the_allowlists() {
    use lied::domain::{
        access, arrangement, collection, file, global_annotation, instrument, membership,
        organization, part_assignment, tag, user, voice, work,
    };
    use lied::file_history;
    type Sort = &'static [(&'static str, &'static str)];
    type Filter = &'static [&'static str];
    type Default = (&'static str, lied::listing::SortDirection);
    let lists: &[(&str, Sort, Filter, Default)] = &[
        (
            "/v1/me/parts",
            access::PARTS_SORT_ALLOWLIST,
            access::PARTS_FILTER_ALLOWLIST,
            access::PARTS_DEFAULT_SORT,
        ),
        (
            "/v1/works",
            work::SORT_ALLOWLIST,
            work::FILTER_ALLOWLIST,
            work::DEFAULT_SORT,
        ),
        (
            "/v1/orgs/{orgId}/arrangements",
            arrangement::SORT_ALLOWLIST,
            arrangement::FILTER_ALLOWLIST,
            arrangement::DEFAULT_SORT,
        ),
        (
            "/v1/orgs/{orgId}/arrangements/{arrangementId}/voices",
            voice::SORT_ALLOWLIST,
            voice::FILTER_ALLOWLIST,
            voice::DEFAULT_SORT,
        ),
        (
            "/v1/orgs/{orgId}/tags",
            tag::SORT_ALLOWLIST,
            tag::FILTER_ALLOWLIST,
            tag::DEFAULT_SORT,
        ),
        (
            "/v1/orgs/{orgId}/collections",
            collection::SORT_ALLOWLIST,
            collection::FILTER_ALLOWLIST,
            collection::DEFAULT_SORT,
        ),
        (
            "/v1/orgs/{orgId}/arrangements/{arrangementId}/annotations",
            global_annotation::SORT_ALLOWLIST,
            global_annotation::FILTER_ALLOWLIST,
            global_annotation::DEFAULT_SORT,
        ),
        (
            "/v1/orgs",
            organization::SORT_ALLOWLIST,
            organization::FILTER_ALLOWLIST,
            organization::DEFAULT_SORT,
        ),
        (
            "/v1/users",
            user::SORT_ALLOWLIST,
            user::FILTER_ALLOWLIST,
            user::DEFAULT_SORT,
        ),
        (
            "/v1/orgs/{orgId}/members",
            membership::SORT_ALLOWLIST,
            membership::FILTER_ALLOWLIST,
            membership::DEFAULT_SORT,
        ),
        (
            "/v1/instruments",
            instrument::SORT_ALLOWLIST,
            instrument::FILTER_ALLOWLIST,
            instrument::DEFAULT_SORT,
        ),
        (
            "/v1/orgs/{orgId}/arrangements/{arrangementId}/files",
            file::SORT_ALLOWLIST,
            file::FILTER_ALLOWLIST,
            file::DEFAULT_SORT,
        ),
        (
            "/v1/orgs/{orgId}/arrangements/{arrangementId}/voices/{voiceId}/files",
            file::SORT_ALLOWLIST,
            file::FILTER_ALLOWLIST,
            file::DEFAULT_SORT,
        ),
        (
            "/v1/orgs/{orgId}/arrangements/{arrangementId}/files/{fileId}/versions",
            file_history::SORT_ALLOWLIST,
            &[],
            file_history::DEFAULT_SORT,
        ),
        (
            "/v1/orgs/{orgId}/arrangements/{arrangementId}/voices/{voiceId}/files/{fileId}/versions",
            file_history::SORT_ALLOWLIST,
            &[],
            file_history::DEFAULT_SORT,
        ),
        (
            "/v1/orgs/{orgId}/collections/{collectionId}/items/{itemId}/assignments",
            part_assignment::SORT_ALLOWLIST,
            part_assignment::FILTER_ALLOWLIST,
            part_assignment::DEFAULT_SORT,
        ),
    ];

    let json = build_openapi_json();
    let mut problems = Vec::new();
    let mut documented_lists = 0;
    for (path, item) in json["paths"].as_object().expect("paths object") {
        let Some(params) = item["get"]["parameters"].as_array() else {
            continue;
        };
        let sort = params.iter().find(|p| p["name"] == "sort");
        let filters: std::collections::BTreeSet<String> = params
            .iter()
            .filter_map(|p| p["name"].as_str())
            .filter_map(|n| n.strip_prefix("filter[")?.strip_suffix(']'))
            .map(str::to_string)
            .collect();
        if sort.is_none() && filters.is_empty() {
            continue;
        }
        documented_lists += 1;
        let Some((_, sort_allow, filter_allow, default)) = lists.iter().find(|(p, ..)| p == path)
        else {
            problems.push(format!(
                "{path}: sorts or filters, but is not in this test's table"
            ));
            continue;
        };

        let description = sort.and_then(|s| s["description"].as_str()).unwrap_or("");
        let allowed_part = description
            .split_once("Allowed fields: ")
            .map(|(_, rest)| rest.split_once(". ").map_or(rest, |(list, _)| list))
            .unwrap_or("");
        let documented: std::collections::BTreeSet<String> = allowed_part
            .split('`')
            .skip(1)
            .step_by(2)
            .map(str::to_string)
            .collect();
        let accepted: std::collections::BTreeSet<String> = sort_allow
            .iter()
            .map(|(wire, _)| wire.to_string())
            .collect();
        if documented != accepted {
            problems.push(format!(
                "{path}: sort documents {documented:?}, allowlist accepts {accepted:?}"
            ));
        }
        // The default is a SQL column; the docs name its wire field.
        let (column, direction) = default;
        let Some((wire, _)) = sort_allow.iter().find(|(_, c)| c == column) else {
            problems.push(format!(
                "{path}: DEFAULT_SORT column {column} is not in the allowlist"
            ));
            continue;
        };
        let word = match direction {
            lied::listing::SortDirection::Asc => "ascending",
            lied::listing::SortDirection::Desc => "descending",
        };
        if allowed_part.matches("(default").count() != 1
            || !allowed_part.contains(&format!("`{wire}` (default, {word})"))
        {
            problems.push(format!(
                "{path}: sort description must name `{wire}` (default, {word}) and no other default"
            ));
        }

        let allowed_filters: std::collections::BTreeSet<String> =
            filter_allow.iter().map(|f| f.to_string()).collect();
        if filters != allowed_filters {
            problems.push(format!(
                "{path}: filters documented {filters:?}, allowlist accepts {allowed_filters:?}"
            ));
        }
    }
    if documented_lists != lists.len() {
        problems.push(format!(
            "{documented_lists} list operations document sort/filter; the table has {}",
            lists.len()
        ));
    }
    assert!(
        problems.is_empty(),
        "Sort/filter docs drift:\n{}",
        problems.join("\n")
    );
}

/// The resource a collection path segment names, in PascalCase and
/// singular: `orgs` → `Org`, `app-passwords` → `AppPassword`,
/// `categories` → `Category`. Shared by the #74 naming tests.
fn resource_of(segment: &str) -> String {
    let singular = if let Some(stem) = segment.strip_suffix("ies") {
        format!("{stem}y")
    } else if segment.ends_with("sses") || segment.ends_with("ches") || segment.ends_with("shes") {
        segment[..segment.len() - 2].to_string()
    } else {
        segment.strip_suffix('s').unwrap_or(segment).to_string()
    };
    singular
        .split('-')
        .map(|part| {
            let mut chars = part.chars();
            chars
                .next()
                .map(|c| c.to_uppercase().collect::<String>() + chars.as_str())
                .unwrap_or_default()
        })
        .collect()
}

/// `resource_of` with a lowercase first letter, plus `Id`: the path
/// parameter a collection segment is followed by.
fn parameter_of(segment: &str) -> String {
    let resource = resource_of(segment);
    let mut chars = resource.chars();
    chars
        .next()
        .map(|c| c.to_lowercase().collect::<String>() + chars.as_str())
        .unwrap_or_default()
        + "Id"
}

/// A schema, following a `$ref` into `components.schemas` when it is one.
fn resolve<'a>(json: &'a Value, schema: &'a Value) -> &'a Value {
    match schema["$ref"].as_str().and_then(|r| r.rsplit('/').next()) {
        Some(name) => &json["components"]["schemas"][name],
        None => schema,
    }
}

#[test]
fn resource_naming_handles_plurals() {
    assert_eq!(parameter_of("orgs"), "orgId");
    assert_eq!(parameter_of("app-passwords"), "appPasswordId");
    assert_eq!(resource_of("categories"), "Category");
    assert_eq!(resource_of("addresses"), "Address");
}

/// Issue #74: a path parameter is named after the collection segment before
/// it, singular, plus `Id` (`orgs/{orgId}`, `members/{memberId}`,
/// `app-passwords/{appPasswordId}`). Since #66 these names are what a bad
/// parameter's Problem Details reports in `errors`, so they are contract.
#[test]
fn path_parameters_are_named_after_their_collection() {
    let json = build_openapi_json();
    let mut violations = Vec::new();
    for path in json["paths"].as_object().expect("paths object").keys() {
        let segments: Vec<&str> = path.split('/').collect();
        for (i, segment) in segments.iter().enumerate() {
            let Some(name) = segment.strip_prefix('{').and_then(|s| s.strip_suffix('}')) else {
                continue;
            };
            let before = segments[i - 1];
            if before.starts_with('{') {
                violations.push(format!(
                    "{path}: {{{name}}} follows another parameter; put a collection segment between them"
                ));
                continue;
            }
            let want = parameter_of(before);
            if name != want {
                violations.push(format!("{path}: {{{name}}} should be {{{want}}}"));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "Path parameter names:\n{}",
        violations.join("\n")
    );
}

/// Issues #74 and #127: request schemas say what they do and to which
/// resource, `<Verb><Resource>Request`, so a generated client never meets a
/// bare `ApplyRequest`. `<Resource>` is the singular of a collection segment:
///
/// - a PATCH body is `Update<Resource>Request`;
/// - a POST to a collection is `Create<Resource>Request`;
/// - a POST to an action on an entity (`…/items/{itemId}/swap`) is the action
///   on that entity, `SwapItemRequest`.
///
/// Every request body is a named schema.
#[test]
fn request_schemas_are_named_after_their_resource() {
    /// Bodies named otherwise, with the reason.
    const EXCEPTIONS: &[(&str, &str)] = &[
        (
            "AttachTagRequest",
            "links an existing tag; it creates no tag",
        ),
        ("MintTokenRequest", "a token is issued, not stored"),
        ("UploadForm", "multipart marker schema for file uploads"),
    ];
    let json = build_openapi_json();
    let mut violations = Vec::new();
    let mut used_exceptions = std::collections::BTreeSet::new();
    for (path, item) in json["paths"].as_object().expect("paths object") {
        for (method, op) in item.as_object().expect("path item") {
            let Some(media) = op["requestBody"]["content"]
                .as_object()
                .and_then(|content| content.values().next())
            else {
                continue;
            };
            // An optional body (`Option<T>`) is `oneOf: [null, $ref]`; it
            // still names its schema.
            let Some(name) = schema_name(&media["schema"]) else {
                violations.push(format!(
                    "{} {path}: the request body is an inline schema; give it a named type",
                    method.to_uppercase()
                ));
                continue;
            };
            if EXCEPTIONS.iter().any(|(n, _)| *n == name) {
                used_exceptions.insert(name.to_string());
                continue;
            }
            let segments: Vec<&str> = path.split('/').collect();
            let expected = match (method.as_str(), segments.as_slice()) {
                ("patch", [.., collection, _id]) => {
                    format!("Update{}Request", resource_of(collection))
                }
                ("post", [.., collection, id, action])
                    if id.starts_with('{') && !action.ends_with('s') =>
                {
                    format!("{}{}Request", resource_of(action), resource_of(collection))
                }
                ("post", [.., collection]) => {
                    format!("Create{}Request", resource_of(collection))
                }
                _ => {
                    violations.push(format!(
                        "{} {path}: no naming rule covers this body",
                        method.to_uppercase()
                    ));
                    continue;
                }
            };
            if name != expected {
                violations.push(format!(
                    "{} {path}: {name} should be {expected}",
                    method.to_uppercase()
                ));
            }
        }
    }
    for (name, _) in EXCEPTIONS {
        if !used_exceptions.contains(*name) {
            violations.push(format!(
                "{name}: listed as an exception but no longer used (remove it)"
            ));
        }
    }
    assert!(
        violations.is_empty(),
        "Request schema names:\n{}",
        violations.join("\n")
    );
}

/// The component a schema refers to: a `$ref`, or the one `$ref` of a
/// nullable `oneOf: [null, $ref]`. `None` for an inline schema.
fn schema_name(schema: &Value) -> Option<&str> {
    let reference = schema["$ref"].as_str().or_else(|| {
        let variants = schema["oneOf"].as_array()?;
        let mut refs = variants.iter().filter_map(|v| v["$ref"].as_str());
        let reference = refs.next()?;
        let rest_null = variants
            .iter()
            .all(|v| v.get("$ref").is_some() || v["type"] == "null");
        (refs.next().is_none() && rest_null).then_some(reference)
    })?;
    reference.rsplit('/').next()
}

/// Every object schema in the document, inline ones (a page's `items`)
/// included, as `(where, properties)`.
fn object_schemas(json: &Value) -> Vec<(String, &serde_json::Map<String, Value>)> {
    fn walk<'a>(
        at: String,
        value: &'a Value,
        found: &mut Vec<(String, &'a serde_json::Map<String, Value>)>,
    ) {
        match value {
            Value::Object(map) => {
                if let Some(properties) = map.get("properties").and_then(Value::as_object) {
                    found.push((at.clone(), properties));
                }
                for (key, child) in map {
                    walk(format!("{at}/{key}"), child, found);
                }
            }
            Value::Array(items) => {
                for (i, child) in items.iter().enumerate() {
                    walk(format!("{at}/{i}"), child, found);
                }
            }
            _ => {}
        }
    }
    let mut found = Vec::new();
    walk(String::new(), json, &mut found);
    found
}

/// Issue #127: a schema is named after what it is (`Arrangement`, `Token`),
/// not after being an answer.
#[test]
fn no_schema_is_called_a_response() {
    let json = build_openapi_json();
    let named: Vec<&String> = json["components"]["schemas"]
        .as_object()
        .expect("schemas object")
        .keys()
        .filter(|name| name.ends_with("Response"))
        .collect();
    assert!(named.is_empty(), "drop the `Response` suffix: {named:?}");
}

/// Issue #127: a field with a fixed vocabulary says so in the contract, in
/// requests and responses alike, so a generated client gets an enum and not a
/// string. `Tag.kind` is free text by design.
#[test]
fn fixed_vocabularies_are_enums() {
    const FIELDS: &[&str] = &["status", "type", "format", "conversionQuality", "role"];
    let json = build_openapi_json();
    let mut checked = std::collections::BTreeSet::new();
    let mut violations = Vec::new();
    for (at, properties) in object_schemas(&json) {
        // RFC 7807 members: `type` is a URI and `status` a number.
        if at.ends_with("/ProblemDetails") {
            continue;
        }
        for field in FIELDS {
            let Some(schema) = properties.get(*field) else {
                continue;
            };
            checked.insert(*field);
            let is_enum = schema_name(schema)
                .is_some_and(|name| json["components"]["schemas"][name]["enum"].is_array());
            if !is_enum {
                violations.push(format!("{at}: `{field}` is not an enum: {schema}"));
            }
        }
    }
    assert!(violations.is_empty(), "{}", violations.join("\n"));
    assert_eq!(checked.len(), FIELDS.len(), "only found {checked:?}");
}

/// The values the contract lists are the ones the server sends and accepts
/// (`active`, not the Rust name `Active`). Checking only that a field is an
/// enum missed exactly that (#127).
#[test]
fn enum_values_in_the_contract_are_the_wire_values() {
    use lied::domain::{arrangement, collection, file, global_annotation, membership};

    fn wire<T: serde::Serialize>(all: &[T]) -> Value {
        serde_json::to_value(all).expect("enum values serialize")
    }
    let json = build_openapi_json();
    for (schema, expected) in [
        ("Role", wire(membership::Role::ALL)),
        (
            "ArrangementStatus",
            wire(arrangement::ArrangementStatus::ALL),
        ),
        ("FileFormat", wire(file::FileFormat::ALL)),
        ("ConversionQuality", wire(file::ConversionQuality::ALL)),
        ("CollectionType", wire(collection::CollectionType::ALL)),
        (
            "AnnotationType",
            wire(global_annotation::AnnotationType::ALL),
        ),
    ] {
        assert_eq!(
            json["components"]["schemas"][schema]["enum"], expected,
            "{schema}"
        );
    }
}

/// Issue #127: the same metadata everywhere. `/v1` serves live rows only, so
/// `deletedAt` could only ever be `null`; an entity that says when it was last
/// written also says who created it; and a collection item's id is
/// `collectionItemId` in every body (paths keep `{itemId}`).
#[test]
fn metadata_fields_are_consistent() {
    let json = build_openapi_json();
    let mut violations = Vec::new();
    for (at, properties) in object_schemas(&json) {
        if properties.contains_key("deletedAt") {
            violations.push(format!("{at}: drop `deletedAt`"));
        }
        if properties.contains_key("updatedAt") && !properties.contains_key("createdBy") {
            violations.push(format!("{at}: has `updatedAt` but no `createdBy`"));
        }
        for name in properties.keys() {
            if name.to_lowercase().ends_with("itemid")
                && !name.to_lowercase().ends_with("collectionitemid")
            {
                violations.push(format!("{at}: `{name}` should be `collectionItemId`"));
            }
        }
    }
    assert!(violations.is_empty(), "{}", violations.join("\n"));
}

/// Issue #74: list endpoints return the `{ items, total, limit, offset }`
/// envelope. An operation answering a bare array (inline or through a named
/// schema) must be listed here with the reason; docs/design.md names the same
/// exceptions.
#[test]
fn unpaginated_lists_are_named_exceptions() {
    const UNPAGINATED: &[(&str, &str)] = &[
        (
            "/v1/orgs/{orgId}/collections/{collectionId}/items",
            "a collection's running order, read as a whole",
        ),
        (
            "/v1/orgs/{orgId}/collections/{collectionId}/sections",
            "a standing collection's few headings, read as a whole to place its pieces",
        ),
        (
            "/v1/orgs/{orgId}/arrangements/{arrangementId}/tags",
            "the tags on one arrangement",
        ),
        ("/v1/app-passwords", "the caller's own devices"),
    ];
    fn is_array(schema: &Value) -> bool {
        match &schema["type"] {
            Value::String(t) => t == "array",
            Value::Array(types) => types.iter().any(|t| t == "array"),
            _ => false,
        }
    }
    let json = build_openapi_json();
    let mut found = Vec::new();
    for (path, item) in json["paths"].as_object().expect("paths object") {
        let schema = &item["get"]["responses"]["200"]["content"]["application/json"]["schema"];
        if is_array(resolve(&json, schema)) {
            found.push(path.clone());
        }
    }
    let mut violations: Vec<String> = found
        .iter()
        .filter(|p| !UNPAGINATED.iter().any(|(u, _)| u == *p))
        .map(|p| format!("{p}: returns a bare array; paginate it or add it here with a reason"))
        .collect();
    violations.extend(
        UNPAGINATED
            .iter()
            .filter(|(u, _)| !found.iter().any(|p| p == u))
            .map(|(u, _)| format!("{u}: listed as unpaginated but is not (remove it)")),
    );
    assert!(
        violations.is_empty(),
        "Pagination:\n{}",
        violations.join("\n")
    );
}

/// The committed snapshot of the `/v1` contract (issue #75).
const SNAPSHOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../docs/openapi.json");

/// Issue #75: `docs/openapi.json` is the `/v1` contract, committed so every
/// change to it shows up as a diff in review. It is the served document —
/// the same utoipa value `/openapi.json` serializes (`infra.rs`), here
/// pretty-printed, with keys in utoipa's own order rather than re-sorted.
/// The production `v1::router` is `api_router` plus middleware layers, which
/// add nothing to the spec. A PR that changes the contract — including a
/// crate version bump, since `info.version` is part of it — regenerates it
/// with `just openapi` (`LIED_UPDATE_OPENAPI_SNAPSHOT=1` on this test).
#[test]
fn openapi_snapshot_is_current() {
    let generated = build_openapi().to_pretty_json().expect("spec serializes") + "\n";
    if std::env::var("LIED_UPDATE_OPENAPI_SNAPSHOT").as_deref() == Ok("1") {
        std::fs::write(SNAPSHOT, &generated).expect("write docs/openapi.json");
        return;
    }
    let committed = match std::fs::read_to_string(SNAPSHOT) {
        Ok(text) => text.replace("\r\n", "\n"),
        Err(error) => panic!(
            "cannot read the contract snapshot at {SNAPSHOT}: {error}. \
             Generate it with `just openapi`."
        ),
    };
    if committed == generated {
        return;
    }
    let first_difference = committed
        .split('\n')
        .zip(generated.split('\n'))
        .enumerate()
        .find(|(_, (a, b))| a != b)
        .map(|(i, (a, b))| format!("at line {}:\n  committed: {a}\n  generated: {b}", i + 1))
        .unwrap_or_else(|| {
            "at the end of the file (one has extra trailing lines or a missing final newline)"
                .to_string()
        });
    panic!(
        "docs/openapi.json is out of date with the /v1 contract.\n\
         If the change is intended, run `just openapi` and commit the result.\n\
         First difference {first_difference}"
    );
}
