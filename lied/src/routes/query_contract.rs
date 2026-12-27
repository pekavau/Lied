//! The `/v1` query-string contract, enforced from the OpenAPI document
//! (#126): a request may only carry the query parameters its operation
//! declares. An undeclared key — a typo (`?limt=1`), a filter the endpoint
//! does not offer (`?filter[family]=brass` on a list without that filter), a
//! `sort` on a list that cannot sort — is a `400 validation-failed` naming the
//! key, never silently ignored (docs/design.md, *HTTP & REST API
//! conventions*: "never silently dropped").
//!
//! The rule lives here, once, rather than in each handler's query struct, so
//! it also covers the endpoints that take no query at all (a detail `GET`,
//! the unpaginated lists) and cannot be forgotten by a new one. Its source is
//! the same document served at `/openapi.json` and committed as
//! `docs/openapi.json`, so the published contract and the accepted
//! parameters cannot drift: a parameter a handler reads but the spec does
//! not declare is refused, and fails that handler's tests.
//!
//! What a declared parameter's *value* may be (a sort field, a filter value,
//! a page size) stays the handler's check.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use axum::extract::{MatchedPath, Request, State};
use axum::http::Method;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use utoipa::openapi::path::{Operation, Parameter, ParameterIn, PathItem};
use utoipa::openapi::OpenApi;

use crate::error::AppError;

/// How many undeclared keys one refusal names. The check runs before
/// authentication, so neither its cost nor the size of its answer may grow
/// with the number of keys a caller sends.
const MAX_REPORTED_KEYS: usize = 10;

/// Declared query parameter names per operation, keyed by method and the
/// axum route pattern (`/v1/orgs/:orgId/members`).
#[derive(Debug, Default)]
pub struct QueryContract {
    operations: HashMap<(Method, String), BTreeSet<String>>,
}

impl QueryContract {
    /// Read every operation's declared query parameters (its own plus its
    /// path item's) out of the OpenAPI document.
    pub fn from_openapi(api: &OpenApi) -> Self {
        let mut operations = HashMap::new();
        for (path, item) in &api.paths.paths {
            let route = axum_route(path);
            let shared = query_names(item.parameters.as_deref());
            for (method, op) in operations_of(item) {
                let mut names = shared.clone();
                names.extend(query_names(op.parameters.as_deref()));
                operations.insert((method, route.clone()), names);
            }
        }
        QueryContract { operations }
    }

    /// The query parameters `method` on `route` declares, or `None` when the
    /// document has no such operation (the request is then left alone: it is
    /// not a documented `/v1` operation, and routing answers it).
    fn declared(&self, method: &Method, route: &str) -> Option<&BTreeSet<String>> {
        let method = if method == Method::HEAD {
            &Method::GET
        } else {
            method
        };
        self.operations.get(&(method.clone(), route.to_string()))
    }

    /// The keys of `query` that `declared` does not name, decoded (a browser
    /// form sends `filter%5Bstatus%5D`), in order of first appearance: the
    /// first [`MAX_REPORTED_KEYS`] of them, where the scan stops.
    fn undeclared(declared: &BTreeSet<String>, query: &str) -> Vec<String> {
        let mut unknown: Vec<String> = Vec::new();
        for (key, _) in form_urlencoded::parse(query.as_bytes()) {
            if !declared.contains(key.as_ref()) && !unknown.iter().any(|k| *k == key) {
                unknown.push(key.into_owned());
                if unknown.len() == MAX_REPORTED_KEYS {
                    break;
                }
            }
        }
        unknown
    }
}

/// `{orgId}` (OpenAPI) → `:orgId` (axum 0.7 route syntax).
fn axum_route(openapi_path: &str) -> String {
    openapi_path
        .split('/')
        .map(
            |segment| match segment.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
                Some(name) => format!(":{name}"),
                None => segment.to_string(),
            },
        )
        .collect::<Vec<_>>()
        .join("/")
}

fn query_names(parameters: Option<&[Parameter]>) -> BTreeSet<String> {
    parameters
        .unwrap_or_default()
        .iter()
        .filter(|p| matches!(p.parameter_in, ParameterIn::Query))
        .map(|p| p.name.clone())
        .collect()
}

fn operations_of(item: &PathItem) -> Vec<(Method, &Operation)> {
    [
        (Method::GET, &item.get),
        (Method::PUT, &item.put),
        (Method::POST, &item.post),
        (Method::DELETE, &item.delete),
        (Method::PATCH, &item.patch),
        (Method::HEAD, &item.head),
        (Method::OPTIONS, &item.options),
        (Method::TRACE, &item.trace),
    ]
    .into_iter()
    .filter_map(|(method, op)| op.as_ref().map(|op| (method, op)))
    .collect()
}

/// The middleware: refuse a request whose query names a parameter its
/// operation does not declare, with a 400 listing such keys (at most
/// [`MAX_REPORTED_KEYS`]) and what the operation does take.
pub async fn enforce(
    State(contract): State<Arc<QueryContract>>,
    request: Request,
    next: Next,
) -> Response {
    let Some(query) = request.uri().query().filter(|q| !q.is_empty()) else {
        return next.run(request).await;
    };
    let declared = request
        .extensions()
        .get::<MatchedPath>()
        .and_then(|route| contract.declared(request.method(), route.as_str()));
    let Some(declared) = declared else {
        return next.run(request).await;
    };
    let unknown = QueryContract::undeclared(declared, query);
    if unknown.is_empty() {
        return next.run(request).await;
    }
    let message = if declared.is_empty() {
        "is not a parameter of this operation, which takes no query parameters".to_string()
    } else {
        let names: Vec<&str> = declared.iter().map(String::as_str).collect();
        format!(
            "is not a parameter of this operation; it takes: {}",
            names.join(", ")
        )
    };
    let mut report = garde::Report::new();
    for key in unknown {
        report.append(garde::Path::new(key), garde::Error::new(message.clone()));
    }
    AppError::Validation(report).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn declared(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    #[test]
    fn openapi_paths_become_axum_routes() {
        assert_eq!(
            axum_route("/v1/orgs/{orgId}/members/{memberId}"),
            "/v1/orgs/:orgId/members/:memberId"
        );
        assert_eq!(axum_route("/v1"), "/v1");
    }

    #[test]
    fn only_undeclared_keys_are_reported_decoded_and_once() {
        let d = declared(&["limit", "filter[role]"]);
        assert!(QueryContract::undeclared(&d, "limit=5&filter%5Brole%5D=owner").is_empty());
        assert_eq!(
            QueryContract::undeclared(&d, "limt=5&filter[x]=1&limt=6&limit=2"),
            vec!["limt".to_string(), "filter[x]".to_string()]
        );
        // A key without `=` is still a key.
        assert_eq!(QueryContract::undeclared(&d, "sort"), vec!["sort"]);
    }

    /// The check runs before authentication: a query of thousands of distinct
    /// unknown keys must not buy a quadratic scan or a multi-megabyte answer.
    #[test]
    fn a_flood_of_unknown_keys_is_reported_only_in_part() {
        let query: Vec<String> = (0..10_000).map(|i| format!("k{i}")).collect();
        let unknown = QueryContract::undeclared(&declared(&["limit"]), &query.join("&"));
        assert_eq!(unknown.len(), MAX_REPORTED_KEYS);
        assert_eq!(unknown[0], "k0");
    }

    #[test]
    fn head_reads_the_get_contract() {
        let mut contract = QueryContract::default();
        contract
            .operations
            .insert((Method::GET, "/v1/x".into()), declared(&["limit"]));
        assert!(contract.declared(&Method::HEAD, "/v1/x").is_some());
        assert!(contract.declared(&Method::POST, "/v1/x").is_none());
    }
}
