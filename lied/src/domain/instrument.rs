//! Instrument: instance-wide controlled vocabulary (docs/design.md Entities:
//! Instrument). Read-only from the application's perspective in phase 1 —
//! only `GET /v1/instruments` exists; admin add/edit lands later behind
//! `is_system_admin`.

use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::PgPool;
use utoipa::ToSchema;
use uuid::Uuid;

/// Wire representation of an `instrument` row. `camelCase` per docs/design.md's
/// JSON-casing convention.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Instrument {
    pub id: Uuid,
    pub key: String,
    pub display_name: String,
    pub aliases: Vec<String>,
    pub family: String,
    pub transposition: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub created_by: Option<Uuid>,
}

/// Sort allowlist for `GET /v1/instruments` (#126): wire name → SQL column.
pub const SORT_ALLOWLIST: &[(&str, &str)] = &[
    ("displayName", "display_name"),
    ("key", "key"),
    ("family", "family"),
];

/// The sort the list uses when the request names none. The OpenAPI
/// description must name it; `sort_and_filter_docs_match_the_allowlists`
/// checks that it does.
pub const DEFAULT_SORT: (&str, crate::listing::SortDirection) =
    ("display_name", crate::listing::SortDirection::Asc);

/// Filter allowlist: `family` is one of [`FAMILIES`].
pub const FILTER_ALLOWLIST: &[&str] = &["family"];

/// The values of `instrument.family` (its CHECK constraint,
/// `0003_instrument.sql`).
pub const FAMILIES: &[&str] = &[
    "brass",
    "woodwind",
    "strings",
    "percussion",
    "keyboard",
    "voice",
    "other",
];

/// One page of instruments in the allowlisted order `sort_column` (from
/// [`SORT_ALLOWLIST`], via `listing::resolve_sort`; `id` breaks ties),
/// optionally of one `family`, plus the total.
pub async fn list_sorted(
    pool: &PgPool,
    limit: i64,
    offset: i64,
    sort_column: &str,
    sort_direction: crate::listing::SortDirection,
    family: Option<&str>,
) -> Result<(Vec<Instrument>, i64), sqlx::Error> {
    use sqlx::Row as _;
    let direction = sort_direction.as_sql();
    // Runtime `sqlx::query`: the ORDER BY column comes from the allowlist only.
    let query = format!(
        r#"
        SELECT id, key, display_name, aliases, family, transposition,
               created_at, updated_at, created_by, count(*) OVER() AS total
        FROM instrument
        WHERE ($3::text IS NULL OR family = $3)
        ORDER BY {sort_column} {direction}, id ASC
        LIMIT $1 OFFSET $2
        "#
    );
    let rows = sqlx::query(&query)
        .bind(limit)
        .bind(offset)
        .bind(family)
        .fetch_all(pool)
        .await?;
    let total = match rows.first() {
        Some(row) => row.try_get::<i64, _>("total")?,
        None => {
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM instrument WHERE ($1::text IS NULL OR family = $1)",
            )
            .bind(family)
            .fetch_one(pool)
            .await?
        }
    };
    let items = rows
        .into_iter()
        .map(|row| {
            Ok(Instrument {
                id: row.try_get("id")?,
                key: row.try_get("key")?,
                display_name: row.try_get("display_name")?,
                aliases: row.try_get("aliases")?,
                family: row.try_get("family")?,
                transposition: row.try_get("transposition")?,
                created_at: row.try_get("created_at")?,
                updated_at: row.try_get("updated_at")?,
                created_by: row.try_get("created_by")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
    Ok((items, total))
}

/// Fetch one page of instruments plus the total live row count, for the
/// `{ items, total, limit, offset }` envelope (the console's pickers; `/v1`
/// uses [`list_sorted`]).
///
/// Ordered by `(display_name, id)` — `display_name` alone is not unique, so a
/// stable tiebreaker is required, otherwise offset pagination could skip or
/// duplicate rows across pages when two instruments share a display name.
///
/// `count(*) OVER()` returns the full live total alongside each row, so the
/// common case is a single round-trip. The window count is only emitted on
/// rows that are returned, so an offset past the end yields an empty page
/// with no total; there we fall back to a dedicated `count(*)` so `total`
/// stays accurate rather than collapsing to 0.
pub async fn list(
    pool: &PgPool,
    limit: i64,
    offset: i64,
) -> Result<(Vec<Instrument>, i64), sqlx::Error> {
    // `created_at`/`updated_at` get an explicit `chrono::DateTime<Utc>`
    // override: sqlx has both its `chrono` and `time` Cargo features enabled
    // in this workspace (the latter pulled in transitively by
    // `tower-sessions-sqlx-store`, which requires sqlx's `time` feature for
    // its own session-expiry column), and when both are present the
    // `query!` macro defaults `timestamptz` columns to
    // `time::OffsetDateTime`. The `as "col: Type"` cast syntax pins the
    // mapping to `chrono` explicitly, per docs/design.md's "Datetime crate:
    // chrono" decision. The `total!` cast asserts the window count is
    // non-null (it always is).
    let rows = sqlx::query!(
        r#"
        SELECT
            id,
            key,
            display_name,
            aliases,
            family,
            transposition,
            created_at as "created_at: DateTime<Utc>",
            updated_at as "updated_at: DateTime<Utc>",
            created_by,
            count(*) OVER() as "total!"
        FROM instrument
        ORDER BY display_name ASC, id ASC
        LIMIT $1 OFFSET $2
        "#,
        limit,
        offset
    )
    .fetch_all(pool)
    .await?;

    let total = match rows.first() {
        Some(row) => row.total,
        // Empty page (offset past the end): the window count returned no
        // rows, so ask for the total directly.
        None => sqlx::query_scalar!(r#"SELECT count(*) FROM instrument"#)
            .fetch_one(pool)
            .await?
            .unwrap_or(0),
    };

    let items = rows
        .into_iter()
        .map(|row| Instrument {
            id: row.id,
            key: row.key,
            display_name: row.display_name,
            aliases: row.aliases,
            family: row.family,
            transposition: row.transposition,
            created_at: row.created_at,
            updated_at: row.updated_at,
            created_by: row.created_by,
        })
        .collect();

    Ok((items, total))
}

/// Whether `id` names an instrument in the vocabulary.
pub async fn exists(pool: &PgPool, id: Uuid) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS(SELECT 1 FROM instrument WHERE id = $1) as "exists!""#,
        id,
    )
    .fetch_one(pool)
    .await
}
