//! Reusable sort/filter/ETag helpers for `/v1` list and detail endpoints
//! (docs/design.md "HTTP & REST API conventions": Sort & filter, Optimistic
//! concurrency).
//!
//! This item (issue #5, Org/User/Membership management) is the first to need
//! these conventions, so the helpers live here rather than ad-hoc per
//! handler — every later phase-1 item reuses them verbatim.
//!
//! Design: each endpoint declares an **allowlist** of sortable/filterable
//! fields mapping a wire field name to a fixed SQL fragment (column
//! reference, already trusted/static). User input is only ever used to
//! *select* among these fixed fragments via a `match`/lookup — never
//! interpolated into SQL directly. An unknown field or direction is a `400`
//! Problem Details ([`AppError::Validation`]) rather than silently ignored,
//! per docs/design.md.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use garde::Report;
use serde::Deserialize;

/// Raw `?sort=field:dir` query parameter, before allowlist validation.
#[derive(Debug, Deserialize, Default)]
pub struct SortParam {
    pub sort: Option<String>,
}

/// A resolved sort: the SQL fragment to order by, plus the direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortDirection {
    Asc,
    Desc,
}

impl SortDirection {
    pub fn as_sql(&self) -> &'static str {
        match self {
            SortDirection::Asc => "ASC",
            SortDirection::Desc => "DESC",
        }
    }
}

/// Parse and validate a `sort=field:dir` parameter against a per-endpoint
/// allowlist (`field name -> trusted SQL fragment`). Returns the matched SQL
/// fragment and direction, or a `400` Problem Details on an unknown field or
/// direction. `None`/empty input resolves to `default`.
pub fn resolve_sort<'a>(
    raw: Option<&str>,
    allowlist: &'a [(&'a str, &'a str)],
    default: (&'a str, SortDirection),
) -> Result<(&'a str, SortDirection), Report> {
    let Some(raw) = raw.filter(|s| !s.is_empty()) else {
        return Ok(default);
    };

    let mut report = Report::new();

    let (field, dir) = match raw.split_once(':') {
        Some((field, dir)) => (field, dir),
        None => (raw, "asc"),
    };

    let sql_fragment = allowlist
        .iter()
        .find(|(name, _)| *name == field)
        .map(|(_, fragment)| *fragment);

    let direction = match dir {
        "asc" => Some(SortDirection::Asc),
        "desc" => Some(SortDirection::Desc),
        _ => None,
    };

    let Some(sql_fragment) = sql_fragment else {
        report.append(
            garde::Path::new("sort"),
            garde::Error::new(format!(
                "unknown sort field '{field}'; allowed: {}",
                allowlist
                    .iter()
                    .map(|(name, _)| *name)
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
        );
        return Err(report);
    };

    let Some(direction) = direction else {
        report.append(
            garde::Path::new("sort"),
            garde::Error::new(format!(
                "unknown sort direction '{dir}'; allowed: asc, desc"
            )),
        );
        return Err(report);
    };

    Ok((sql_fragment, direction))
}

/// Raw `?filter[field]=value` query parameters, before allowlist validation:
/// field name → value, decoded. They come from
/// [`ApiListQuery`](crate::routes::params::ApiListQuery), which decodes them
/// in the same pass as the list's other query parameters (#69).
pub type RawFilters = HashMap<String, String>;

/// Validate raw filters against a per-endpoint allowlist of field names.
/// Returns the validated `(field, value)` pairs in allowlist order (for
/// deterministic SQL fragment ordering), or a `400` Problem Details on any
/// unrecognized field.
pub fn resolve_filters(
    raw: &RawFilters,
    allowlist: &[&str],
) -> Result<Vec<(String, String)>, Report> {
    let mut report = Report::new();
    let mut resolved = Vec::new();

    for (field, value) in raw {
        if allowlist.contains(&field.as_str()) {
            resolved.push((field.clone(), value.clone()));
        } else {
            report.append(
                garde::Path::new("filter"),
                garde::Error::new(format!(
                    "unknown filter field '{field}'; allowed: {}",
                    allowlist.join(", ")
                )),
            );
        }
    }

    if report.is_empty() {
        Ok(resolved)
    } else {
        Err(report)
    }
}

/// Derive the `ETag` header value from an entity's `updated_at`: the
/// millisecond-epoch timestamp, quoted (docs/design.md: "ETags derived from
/// `updated_at` (millisecond epoch)").
pub fn etag_for(updated_at: DateTime<Utc>) -> String {
    format!("\"{}\"", updated_at.timestamp_millis())
}

/// Parse an `If-Match` header value back into the millisecond-epoch it
/// encodes, stripping the surrounding quotes a well-formed `ETag` carries.
/// Returns `None` if the header is absent or doesn't parse as an integer —
/// callers treat that as "no valid precondition supplied".
pub fn parse_if_match(header_value: Option<&str>) -> Option<i64> {
    header_value
        .map(|v| v.trim().trim_matches('"'))
        .and_then(|v| v.parse::<i64>().ok())
}

/// Check an `If-Match` header against an entity's current `updated_at`.
/// Returns `Ok(())` when they match (millisecond precision); `Err(())` on
/// any mismatch *or* a missing/unparseable header — callers map `Err` to
/// [`crate::error::AppError::PreconditionFailed`]. Per docs/design.md,
/// `PATCH`/`PUT`/`DELETE` MUST send `If-Match`, so "missing" is itself a
/// precondition failure, not a pass-through.
///
/// The `()` error deliberately carries no information: every caller maps it
/// to the exact same `AppError::PreconditionFailed` regardless of *why* the
/// check failed (stale vs. missing vs. unparseable), so a richer error type
/// would only add variants nothing inspects.
#[allow(clippy::result_unit_err)]
pub fn check_if_match(header_value: Option<&str>, updated_at: DateTime<Utc>) -> Result<(), ()> {
    let current_ms = updated_at.timestamp_millis();
    match parse_if_match(header_value) {
        Some(supplied_ms) if supplied_ms == current_ms => Ok(()),
        _ => Err(()),
    }
}

/// The `/v1` `If-Match` gate for a guarded write against an entity last
/// written at `updated_at` (docs/design.md: PATCH/PUT/DELETE MUST send
/// `If-Match`):
///
/// - no `If-Match` header at all: `428 Precondition Required` (RFC 6585), so
///   a client can tell "send the ETag" apart from a stale copy (#126);
/// - a header that is not this entity's current ETag — stale, malformed, or
///   `*`: `412 Precondition Failed`.
///
/// The domain write re-checks the version atomically (#64); this is the
/// early answer.
pub fn require_if_match(
    headers: &axum::http::HeaderMap,
    updated_at: DateTime<Utc>,
) -> Result<(), crate::error::AppError> {
    if !headers.contains_key(axum::http::header::IF_MATCH) {
        return Err(crate::error::AppError::PreconditionRequired);
    }
    check_if_match(if_match_header(headers), updated_at)
        .map_err(|()| crate::error::AppError::PreconditionFailed)
}

/// The version a guarded domain write takes for `updated_at` — the number in
/// its ETag. Pass the version of the row the `If-Match` check was made
/// against, so the write itself re-checks it (issue #64).
pub fn version_of(updated_at: DateTime<Utc>) -> i64 {
    updated_at.timestamp_millis()
}

/// A guarded write matched no row: either someone else wrote first (`412`)
/// or the row went away (`404`). `still_there` re-reads it the way the
/// handler read it before writing; it only runs on this failure path.
pub async fn stale_or_gone<T>(
    still_there: impl std::future::Future<Output = Result<T, crate::error::AppError>>,
) -> crate::error::AppError {
    match still_there.await {
        Ok(_) => crate::error::AppError::PreconditionFailed,
        Err(crate::error::AppError::NotFound) => crate::error::AppError::NotFound,
        Err(other) => other,
    }
}

/// The raw `If-Match` header value, if present and ASCII.
pub fn if_match_header(headers: &axum::http::HeaderMap) -> Option<&str> {
    headers
        .get(axum::http::header::IF_MATCH)
        .and_then(|v| v.to_str().ok())
}

/// A JSON `200` response carrying the entity's `ETag`.
pub fn etag_response<T: serde::Serialize>(
    body: T,
    updated_at: DateTime<Utc>,
) -> axum::response::Response {
    etag_response_status(axum::http::StatusCode::OK, body, updated_at)
}

/// A JSON response with an explicit status (e.g. `201` on create) carrying
/// the entity's `ETag`, so the header the OpenAPI spec declares is emitted.
/// The one copy every `/v1` module uses.
pub fn etag_response_status<T: serde::Serialize>(
    status: axum::http::StatusCode,
    body: T,
    updated_at: DateTime<Utc>,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    let mut response = axum::Json(body).into_response();
    *response.status_mut() = status;
    response.headers_mut().insert(
        axum::http::header::ETAG,
        axum::http::HeaderValue::from_str(&etag_for(updated_at))
            .unwrap_or_else(|_| axum::http::HeaderValue::from_static("\"0\"")),
    );
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    const ALLOWLIST: &[(&str, &str)] = &[("name", "o.name"), ("createdAt", "o.created_at")];

    #[test]
    fn resolve_sort_defaults_when_absent() {
        let (frag, dir) =
            resolve_sort(None, ALLOWLIST, ("o.name", SortDirection::Asc)).expect("default sort");
        assert_eq!(frag, "o.name");
        assert_eq!(dir, SortDirection::Asc);
    }

    #[test]
    fn resolve_sort_accepts_allowlisted_field() {
        let (frag, dir) = resolve_sort(
            Some("createdAt:desc"),
            ALLOWLIST,
            ("o.name", SortDirection::Asc),
        )
        .expect("valid sort");
        assert_eq!(frag, "o.created_at");
        assert_eq!(dir, SortDirection::Desc);
    }

    #[test]
    fn resolve_sort_defaults_direction_to_asc_when_omitted() {
        let (frag, dir) =
            resolve_sort(Some("name"), ALLOWLIST, ("o.name", SortDirection::Asc)).unwrap();
        assert_eq!(frag, "o.name");
        assert_eq!(dir, SortDirection::Asc);
    }

    #[test]
    fn resolve_sort_rejects_unknown_field() {
        let result = resolve_sort(
            Some("dangerous; DROP TABLE organization--:asc"),
            ALLOWLIST,
            ("o.name", SortDirection::Asc),
        );
        assert!(result.is_err());
    }

    #[test]
    fn resolve_sort_rejects_unknown_direction() {
        let result = resolve_sort(
            Some("name:sideways"),
            ALLOWLIST,
            ("o.name", SortDirection::Asc),
        );
        assert!(result.is_err());
    }

    #[test]
    fn resolve_filters_accepts_allowlisted_fields() {
        let mut raw = RawFilters::new();
        raw.insert("role".to_string(), "owner".to_string());
        let resolved = resolve_filters(&raw, &["role"]).expect("valid filter");
        assert_eq!(resolved, vec![("role".to_string(), "owner".to_string())]);
    }

    #[test]
    fn resolve_filters_rejects_unknown_field() {
        let mut raw = RawFilters::new();
        raw.insert("password_hash".to_string(), "x".to_string());
        let result = resolve_filters(&raw, &["role"]);
        assert!(result.is_err());
    }

    #[test]
    fn etag_for_uses_millisecond_epoch() {
        let dt = Utc.timestamp_millis_opt(1_700_000_000_123).unwrap();
        assert_eq!(etag_for(dt), "\"1700000000123\"");
    }

    #[test]
    fn check_if_match_passes_on_exact_match() {
        let dt = Utc.timestamp_millis_opt(1_700_000_000_123).unwrap();
        assert_eq!(check_if_match(Some("\"1700000000123\""), dt), Ok(()));
    }

    #[test]
    fn check_if_match_fails_on_stale_value() {
        let dt = Utc.timestamp_millis_opt(1_700_000_000_123).unwrap();
        assert_eq!(check_if_match(Some("\"1699999999999\""), dt), Err(()));
    }

    #[test]
    fn check_if_match_fails_when_missing() {
        let dt = Utc.timestamp_millis_opt(1_700_000_000_123).unwrap();
        assert_eq!(check_if_match(None, dt), Err(()));
    }
}
