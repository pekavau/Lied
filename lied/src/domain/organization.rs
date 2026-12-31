//! Organization: an orchestra or ensemble (docs/design.md Entities: Organization).
//!
//! Issue #5 (Org/User/Membership management) adds full CRUD: create/delete
//! are system-admin-gated instance operations (no `deleted_at` — deletion is
//! an admin-gated hard delete per docs/design.md); list/get are open to any
//! authenticated user (browsing the org directory is low-sensitivity).
//! Update is limited to `name` in phase 1 — `slug` is immutable per the
//! WebDAV-layout decision and renaming is a separate, explicit, audited op
//! deferred to a later item.

use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::PgPool;
use utoipa::ToSchema;
use uuid::Uuid;

/// Wire representation of an `organization` row. `camelCase` per docs/design.md's
/// JSON-casing convention.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Organization {
    pub id: Uuid,
    pub name: String,
    pub slug: String,
    /// Musicians read the whole archive, not only their assigned parts
    /// (#119); see [`crate::domain::access::ReadScope`].
    pub musicians_read_archive: bool,
    /// The reader app's colour for this org, `#rrggbb` in lowercase; `None`
    /// is Lied's own (#168).
    pub accent_color: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub created_by: Option<Uuid>,
}

#[derive(thiserror::Error, Debug)]
pub enum OrganizationError {
    #[error("database error")]
    Database(#[from] sqlx::Error),
    #[error("slug already exists")]
    DuplicateSlug,
}

fn map_insert_error(err: sqlx::Error) -> OrganizationError {
    if let sqlx::Error::Database(ref db_err) = err {
        if db_err.constraint() == Some("organization_slug_key") {
            return OrganizationError::DuplicateSlug;
        }
    }
    OrganizationError::Database(err)
}

/// Slugify an organization name into the form used for `Organization.slug`
/// (immutable). The shared algorithm is [`crate::slug::slugify`]; this
/// wrapper names the fallback and is where organization-only rules (reserved
/// words, say) would go.
pub fn slugify(input: &str) -> String {
    crate::slug::slugify(input, "organization")
}

/// Insert a new organization row.
pub async fn create(
    pool: &PgPool,
    id: Uuid,
    name: &str,
    slug: &str,
    created_by: Option<Uuid>,
) -> Result<Organization, OrganizationError> {
    let row = sqlx::query!(
        r#"
        INSERT INTO organization (id, name, slug, created_by)
        VALUES ($1, $2, $3, $4)
        RETURNING
            id, name, slug, musicians_read_archive, accent_color,
            created_at as "created_at: DateTime<Utc>",
            updated_at as "updated_at: DateTime<Utc>",
            created_by
        "#,
        id,
        name,
        slug,
        created_by,
    )
    .fetch_one(pool)
    .await
    .map_err(map_insert_error)?;

    Ok(Organization {
        id: row.id,
        name: row.name,
        slug: row.slug,
        musicians_read_archive: row.musicians_read_archive,
        accent_color: row.accent_color,
        created_at: row.created_at,
        updated_at: row.updated_at,
        created_by: row.created_by,
    })
}

/// Look up an organization by id.
pub async fn find_by_id(pool: &PgPool, id: Uuid) -> Result<Option<Organization>, sqlx::Error> {
    let row = sqlx::query!(
        r#"
        SELECT
            id, name, slug, musicians_read_archive, accent_color,
            created_at as "created_at: DateTime<Utc>",
            updated_at as "updated_at: DateTime<Utc>",
            created_by
        FROM organization
        WHERE id = $1
        "#,
        id,
    )
    .fetch_optional(pool)
    .await?;

    Ok(row.map(|row| Organization {
        id: row.id,
        name: row.name,
        slug: row.slug,
        musicians_read_archive: row.musicians_read_archive,
        accent_color: row.accent_color,
        created_at: row.created_at,
        updated_at: row.updated_at,
        created_by: row.created_by,
    }))
}

/// Sort allowlist for `GET /v1/orgs` (docs/design.md "Sort & filter": per-endpoint
/// allowlist). Default sort is `name:asc`.
pub const SORT_ALLOWLIST: &[(&str, &str)] = &[
    ("name", "name"),
    ("slug", "slug"),
    ("createdAt", "created_at"),
];

/// The sort a list uses when the request names none: (SQL column from
/// [`SORT_ALLOWLIST`], direction). The OpenAPI description must name it;
/// `sort_and_filter_docs_match_the_allowlists` checks that it does.
pub const DEFAULT_SORT: (&str, crate::listing::SortDirection) =
    ("name", crate::listing::SortDirection::Asc);

/// Filter allowlist for `GET /v1/orgs`: `?filter[name]=` does a case-insensitive
/// substring match (phase-1 ILIKE search, per docs/design.md's basic-search scope).
pub const FILTER_ALLOWLIST: &[&str] = &["name"];

/// Fetch one page of organizations plus the total row count, with an
/// allowlisted sort column/direction and an allowlisted `name` ILIKE filter.
/// `sort_column`/`sort_direction` come from [`crate::listing::resolve_sort`]
/// against [`SORT_ALLOWLIST`] — by the time this function runs the values are
/// trusted fixed SQL fragments, never raw user input, so building the query
/// string with `format!` here does not reopen the SQL-injection surface the
/// allowlist closes.
///
/// `reachable_by`: `Some(user)` keeps only the organizations that user
/// reaches ([`crate::domain::access::reaches_org_sql`]: a member, a guest
/// with a live part assignment, or a system admin, who reaches all), as
/// `GET /v1/orgs` lists them (#124); `None` lists every organization, for the
/// system-admin console.
pub async fn list(
    pool: &PgPool,
    limit: i64,
    offset: i64,
    sort_column: &str,
    sort_direction: crate::listing::SortDirection,
    name_filter: Option<&str>,
    reachable_by: Option<Uuid>,
) -> Result<(Vec<Organization>, i64), sqlx::Error> {
    let direction = sort_direction.as_sql();
    let reach = crate::domain::access::reaches_org_sql("$4", "organization.id");
    // `sort_column`/`direction` are always one of the fixed fragments in
    // SORT_ALLOWLIST/SortDirection::as_sql, never raw input (see allowlist
    // note above) — `id` is appended as a stable tiebreaker since `name`/
    // `slug`/`created_at` are not guaranteed unique.
    // This is a runtime `sqlx::query` (the ORDER BY is built from allowlisted
    // fragments, so the compile-time macro can't be used). The column aliases
    // here are therefore plain SQL identifiers — NOT the `"name!: Type"`
    // cast-annotation syntax, which is a `query!`-macro-only feature and would
    // be sent verbatim to Postgres as a malformed identifier.
    let query = format!(
        r#"
        SELECT
            id, name, slug, musicians_read_archive, accent_color,
            created_at,
            updated_at,
            created_by,
            count(*) OVER() as total
        FROM organization
        WHERE ($3::text IS NULL OR name ILIKE '%' || $3 || '%')
          AND ($4::uuid IS NULL OR {reach})
        ORDER BY {sort_column} {direction}, id ASC
        LIMIT $1 OFFSET $2
        "#
    );

    let rows = sqlx::query(&query)
        .bind(limit)
        .bind(offset)
        .bind(name_filter)
        .bind(reachable_by)
        .fetch_all(pool)
        .await?;

    use sqlx::Row;
    let total = match rows.first() {
        Some(row) => row.try_get::<i64, _>("total")?,
        None => {
            let reach = crate::domain::access::reaches_org_sql("$2", "organization.id");
            let count_query = format!(
                "SELECT count(*) FROM organization
                 WHERE ($1::text IS NULL OR name ILIKE '%' || $1 || '%')
                   AND ($2::uuid IS NULL OR {reach})"
            );
            sqlx::query_scalar::<_, i64>(&count_query)
                .bind(name_filter)
                .bind(reachable_by)
                .fetch_one(pool)
                .await?
        }
    };

    let items = rows
        .into_iter()
        .map(|row| {
            Ok(Organization {
                id: row.try_get("id")?,
                name: row.try_get("name")?,
                slug: row.try_get("slug")?,
                musicians_read_archive: row.try_get("musicians_read_archive")?,
                accent_color: row.try_get("accent_color")?,
                created_at: row.try_get("created_at")?,
                updated_at: row.try_get("updated_at")?,
                created_by: row.try_get("created_by")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;

    Ok((items, total))
}

/// Update an organization's `name`. `slug` is immutable (see module doc).
/// Returns the updated row, or `None` if no row matched `id`.
///
/// `expected_version`: see [guarded writes](crate::domain#guarded-writes).
pub async fn update_name(
    pool: &PgPool,
    id: Uuid,
    expected_version: Option<i64>,
    name: &str,
) -> Result<Option<Organization>, sqlx::Error> {
    let row = sqlx::query!(
        r#"
        UPDATE organization
        SET name = $2, updated_at = now()
        WHERE id = $1 AND ($3::bigint IS NULL OR floor(extract(epoch FROM updated_at) * 1000)::bigint = $3)
        RETURNING
            id, name, slug, musicians_read_archive, accent_color,
            created_at as "created_at: DateTime<Utc>",
            updated_at as "updated_at: DateTime<Utc>",
            created_by
        "#,
        id,
        name,
        expected_version,
    )
    .fetch_optional(pool)
    .await?;

    Ok(row.map(|row| Organization {
        id: row.id,
        name: row.name,
        slug: row.slug,
        musicians_read_archive: row.musicians_read_archive,
        accent_color: row.accent_color,
        created_at: row.created_at,
        updated_at: row.updated_at,
        created_by: row.created_by,
    }))
}

/// What the owner decides for the org ("Org settings" in the permission
/// matrix).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgSettings {
    pub musicians_read_archive: bool,
    /// As [`parse_color`] returns it.
    pub accent_color: Option<String>,
}

impl Organization {
    pub fn settings(&self) -> OrgSettings {
        OrgSettings {
            musicians_read_archive: self.musicians_read_archive,
            accent_color: self.accent_color.clone(),
        }
    }
}

/// Lied's own colour, which the reader app uses where an org has none
/// (`app/lib/src/theme.dart`).
pub const DEFAULT_ACCENT_COLOR: &str = "#8b4a78";

/// `#rrggbb`, in the lowercase form it is stored in; `None` if it is anything
/// else.
pub fn parse_color(input: &str) -> Option<String> {
    let digits = input.strip_prefix('#')?;
    (digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| input.to_ascii_lowercase())
}

/// Set the org's settings (#119, #168; owner-only, checked by the caller).
/// Returns the updated row, or `None` if no row matched `id` (or, with
/// `expected_version`, it changed meanwhile).
///
/// `expected_version`: see [guarded writes](crate::domain#guarded-writes).
pub async fn update_settings(
    pool: &PgPool,
    id: Uuid,
    expected_version: Option<i64>,
    settings: &OrgSettings,
) -> Result<Option<Organization>, sqlx::Error> {
    let row = sqlx::query!(
        r#"
        UPDATE organization
        SET musicians_read_archive = $2, accent_color = $4, updated_at = now()
        WHERE id = $1 AND ($3::bigint IS NULL OR floor(extract(epoch FROM updated_at) * 1000)::bigint = $3)
        RETURNING
            id, name, slug, musicians_read_archive, accent_color,
            created_at as "created_at: DateTime<Utc>",
            updated_at as "updated_at: DateTime<Utc>",
            created_by
        "#,
        id,
        settings.musicians_read_archive,
        expected_version,
        settings.accent_color,
    )
    .fetch_optional(pool)
    .await?;

    Ok(row.map(|row| Organization {
        id: row.id,
        name: row.name,
        slug: row.slug,
        musicians_read_archive: row.musicians_read_archive,
        accent_color: row.accent_color,
        created_at: row.created_at,
        updated_at: row.updated_at,
        created_by: row.created_by,
    }))
}

/// Hard-delete an organization, cascading in the FK-safe order documented in
/// docs/design.md ("Cascade order"): PartAssignments -> CollectionItems ->
/// CollectionSections -> Collections -> ArrangementTags -> Tags -> GlobalAnnotations -> Files ->
/// Voices -> Arrangements -> Memberships -> the Organization row. Phase 1 has
/// no File/Voice/Arrangement/Collection/etc. domain modules yet (later
/// items), but the *tables* already exist (issue #3 migrations), so this
/// function deletes from all of them now — leaving any out would silently
/// leave orphaned rows the moment those entities are populated by later
/// items, which would be a much harder bug to find than a few `DELETE`s
/// against currently-empty tables today.
///
/// Runs in a single transaction: either the whole cascade commits or none of
/// it does. MinIO objects are not touched here: object cleanup for a
/// hard-deleted org is not yet built, so the org's objects stay in the bucket.
/// Flagged here rather than silently doing nothing.
///
/// `expected_version`: see [guarded writes](crate::domain#guarded-writes).
pub async fn delete(
    pool: &PgPool,
    id: Uuid,
    expected_version: Option<i64>,
) -> Result<bool, sqlx::Error> {
    let mut tx = pool.begin().await?;

    // Lock the row at the caller's version before the cascade, so a stale
    // delete removes nothing (the transaction rolls back on return).
    let locked = sqlx::query_scalar!(
        r#"SELECT id FROM organization WHERE id = $1 AND ($2::bigint IS NULL OR floor(extract(epoch FROM updated_at) * 1000)::bigint = $2) FOR UPDATE"#,
        id,
        expected_version,
    )
    .fetch_optional(&mut *tx)
    .await?;
    if locked.is_none() {
        return Ok(false);
    }

    sqlx::query!(
        r#"
        DELETE FROM part_assignment
        WHERE collection_item_id IN (
            SELECT ci.id FROM collection_item ci
            JOIN collection c ON c.id = ci.collection_id
            WHERE c.organization_id = $1
        )
        "#,
        id
    )
    .execute(&mut *tx)
    .await?;

    sqlx::query!(
        r#"
        DELETE FROM collection_item
        WHERE collection_id IN (SELECT id FROM collection WHERE organization_id = $1)
        "#,
        id
    )
    .execute(&mut *tx)
    .await?;

    sqlx::query!(
        r#"
        DELETE FROM collection_section
        WHERE collection_id IN (SELECT id FROM collection WHERE organization_id = $1)
        "#,
        id
    )
    .execute(&mut *tx)
    .await?;

    sqlx::query!(r#"DELETE FROM collection WHERE organization_id = $1"#, id)
        .execute(&mut *tx)
        .await?;

    sqlx::query!(
        r#"
        DELETE FROM arrangement_tag
        WHERE tag_id IN (SELECT id FROM tag WHERE organization_id = $1)
           OR arrangement_id IN (SELECT id FROM arrangement WHERE organization_id = $1)
        "#,
        id
    )
    .execute(&mut *tx)
    .await?;

    sqlx::query!(r#"DELETE FROM tag WHERE organization_id = $1"#, id)
        .execute(&mut *tx)
        .await?;

    sqlx::query!(
        r#"
        DELETE FROM global_annotation
        WHERE arrangement_id IN (SELECT id FROM arrangement WHERE organization_id = $1)
        "#,
        id
    )
    .execute(&mut *tx)
    .await?;

    sqlx::query!(
        r#"
        DELETE FROM file
        WHERE arrangement_id IN (SELECT id FROM arrangement WHERE organization_id = $1)
        "#,
        id
    )
    .execute(&mut *tx)
    .await?;

    sqlx::query!(
        r#"
        DELETE FROM voice_instrument
        WHERE voice_id IN (
            SELECT v.id FROM voice v
            JOIN arrangement a ON a.id = v.arrangement_id
            WHERE a.organization_id = $1
        )
        "#,
        id
    )
    .execute(&mut *tx)
    .await?;

    sqlx::query!(
        r#"
        DELETE FROM voice
        WHERE arrangement_id IN (SELECT id FROM arrangement WHERE organization_id = $1)
        "#,
        id
    )
    .execute(&mut *tx)
    .await?;

    sqlx::query!(r#"DELETE FROM arrangement WHERE organization_id = $1"#, id)
        .execute(&mut *tx)
        .await?;

    sqlx::query!(r#"DELETE FROM membership WHERE organization_id = $1"#, id)
        .execute(&mut *tx)
        .await?;

    let result = sqlx::query!(r#"DELETE FROM organization WHERE id = $1"#, id)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;

    Ok(result.rows_affected() > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_color_is_six_hex_digits_stored_in_lowercase() {
        assert_eq!(parse_color("#8B4A78").as_deref(), Some("#8b4a78"));
        assert_eq!(
            parse_color(DEFAULT_ACCENT_COLOR).as_deref(),
            Some(DEFAULT_ACCENT_COLOR)
        );
        for wrong in [
            "", "#", "8b4a78", "#8b4a7", "#8b4a780", "#8b4a7g", "red", "#äää",
        ] {
            assert_eq!(parse_color(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn slugify_matches_user_slugify() {
        assert_eq!(slugify("Vienna Philharmonic"), "vienna-philharmonic");
    }
}
