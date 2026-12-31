//! Who reads what of an organization's archive (docs/design.md, *Auth &
//! access*). Two rules live here, and only here:
//!
//! - **The read scope** ([`ReadScope`], [`read_scope`]): staff read the whole
//!   archive; a `musician` reads only their assigned parts, unless the org has
//!   opened the archive to musicians (`Organization.musicians_read_archive`,
//!   #119); everyone else (a guest, a non-member) reads only assigned parts.
//! - **What an assignment grants**: "a `PartAssignment` implicitly grants the
//!   assigned user read access to that voice's files for as long as the
//!   assignment exists, regardless of Membership in the org"
//!   ([`assigned_voice`], [`assigned_arrangement`]).
//!
//! The WebDAV tree ([`crate::webdav::access`]) and the `/v1` read paths
//! ([`crate::auth::authz::require_voice_reader_v1`] and
//! [`crate::auth::authz::require_arrangement_reader_v1`]) both call these, so
//! a musician or a guest sees the same voices over either surface, and
//! `GET /v1/me/parts` lists only parts these functions let the caller open.
//!
//! An assignment counts only while everything it hangs from is live: the
//! collection item and its collection, the voice and its arrangement.
//! Removing a piece from a collection, or deleting the collection, voice or
//! arrangement, ends the access without touching the assignment row.

use sqlx::PgPool;
use uuid::Uuid;

use crate::domain::membership::Role;

/// How much of an organization's archive (arrangements, voices, full scores
/// and their files) a caller may **read**. Writes are a separate question,
/// decided by role ([`Role::can_edit_arrangements`] and friends): an
/// [`ReadScope::Archive`] musician still writes nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadScope {
    /// `owner` / `archivist` / `conductor`: everything, licensing fields
    /// included.
    Staff,
    /// A `musician` in an org with `musicians_read_archive` on: every
    /// arrangement, voice and full score, read-only. Licensing and purchase
    /// fields stay the archive's business, as for [`ReadScope::Restricted`].
    Archive,
    /// A `musician` otherwise, or a guest or non-member: only what a live part
    /// assignment grants ([`assigned_voice`], [`assigned_arrangement`]).
    Restricted,
}

impl ReadScope {
    /// Whether this scope reads every arrangement, voice and score, assigned
    /// or not.
    pub fn reads_everything(self) -> bool {
        !matches!(self, ReadScope::Restricted)
    }

    /// Whether this scope reads and writes **personal annotations** under any
    /// voice it can read (#124). Only staff do. Everyone else, a musician
    /// whose org opened its archive included, reads and writes annotations
    /// only under a voice they hold a live part assignment on
    /// ([`assigned_voice`]): a substitute sees the regular player's markings
    /// on the part they play, and nobody marks up a part they don't play.
    pub fn annotates_any_voice(self) -> bool {
        matches!(self, ReadScope::Staff)
    }
}

/// The read scope for a `role` (`None`: no membership) in an org whose
/// `musicians_read_archive` setting is `musicians_read_archive`. A pure
/// function, so the rule is testable without a database; [`read_scope`] feeds
/// it from one, with a system admin's role already raised to `owner`
/// ([`role_with_admin`]).
pub fn scope_for(role: Option<Role>, musicians_read_archive: bool) -> ReadScope {
    match role {
        Some(Role::Owner | Role::Archivist | Role::Conductor) => ReadScope::Staff,
        Some(Role::Musician) if musicians_read_archive => ReadScope::Archive,
        Some(Role::Musician) | None => ReadScope::Restricted,
    }
}

/// The role a user acts with in an org: their membership role, except that a
/// **system admin is owner-equivalent in every org**, member or not (#124).
/// `/v1` ([`crate::auth::authz::require_org_role`]) and WebDAV (its write
/// checks and [`read_scope`]) follow this one rule.
pub fn role_with_admin(membership_role: Option<Role>, is_system_admin: bool) -> Option<Role> {
    if is_system_admin {
        Some(Role::Owner)
    } else {
        membership_role
    }
}

/// What [`read_scope`] and [`effective_role`] read, in one query.
struct Standing {
    role: Option<Role>,
    musicians_read_archive: bool,
}

async fn standing(
    pool: &PgPool,
    organization_id: Uuid,
    user_id: Uuid,
) -> Result<Option<Standing>, sqlx::Error> {
    let row = sqlx::query!(
        r#"SELECT o.musicians_read_archive,
                  m.role AS "role?",
                  COALESCE((SELECT u.is_system_admin FROM "user" u WHERE u.id = $2), false)
                      AS "is_system_admin!"
           FROM organization o
           LEFT JOIN membership m ON m.organization_id = o.id AND m.user_id = $2
           WHERE o.id = $1"#,
        organization_id,
        user_id,
    )
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|r| {
        // The `role` column is CHECK-constrained, so `parse` cannot fail for
        // real data; on drift, fall back to the least-privileged role.
        let role = r
            .role
            .map(|role| Role::parse(&role).unwrap_or(Role::Musician));
        Standing {
            role: role_with_admin(role, r.is_system_admin),
            musicians_read_archive: r.musicians_read_archive,
        }
    }))
}

/// `user_id`'s read scope in organization `organization_id`, or `None` if the
/// organization does not exist. A system admin reads as staff
/// ([`role_with_admin`]).
pub async fn read_scope(
    pool: &PgPool,
    organization_id: Uuid,
    user_id: Uuid,
) -> Result<Option<ReadScope>, sqlx::Error> {
    Ok(standing(pool, organization_id, user_id)
        .await?
        .map(|s| scope_for(s.role, s.musicians_read_archive)))
}

/// The role `user_id` acts with in `organization_id` ([`role_with_admin`]):
/// `None` for a non-member who is not a system admin, or a missing org. Write
/// checks match on this, never on the [`ReadScope`].
pub async fn effective_role(
    pool: &PgPool,
    organization_id: Uuid,
    user_id: Uuid,
) -> Result<Option<Role>, sqlx::Error> {
    Ok(standing(pool, organization_id, user_id)
        .await?
        .and_then(|s| s.role))
}

/// SQL condition, for runtime-built queries: the user bound at `user_param`
/// **reaches** the organization whose id is `org_id` (a column such as
/// `o.id`): they are a system admin, a member, or hold a live part assignment
/// there (a guest). The organizations list and `GET /v1/orgs/{orgId}` (#124)
/// and the WebDAV `/orgs` root show exactly the organizations a caller
/// reaches. Both arguments are fixed fragments from the caller, never input.
pub(crate) fn reaches_org_sql(user_param: &str, org_id: &str) -> String {
    let assigned = live_assignment_on_arrangement_sql(user_param, "a_reach.id");
    format!(
        r#"(EXISTS (SELECT 1 FROM "user" u_reach
                    WHERE u_reach.id = {user_param} AND u_reach.is_system_admin)
            OR EXISTS (SELECT 1 FROM membership m_reach
                       WHERE m_reach.organization_id = {org_id} AND m_reach.user_id = {user_param})
            OR EXISTS (SELECT 1 FROM arrangement a_reach
                       WHERE a_reach.organization_id = {org_id} AND a_reach.deleted_at IS NULL
                         AND {assigned}))"#
    )
}

/// Whether `user_id` reaches organization `organization_id`
/// ([`reaches_org_sql`]); `false` for a missing organization.
pub async fn reaches_org(
    pool: &PgPool,
    organization_id: Uuid,
    user_id: Uuid,
) -> Result<bool, sqlx::Error> {
    let query = format!(
        "SELECT EXISTS (SELECT 1 FROM organization o WHERE o.id = $1 AND {})",
        reaches_org_sql("$2", "o.id")
    );
    sqlx::query_scalar::<_, bool>(&query)
        .bind(organization_id)
        .bind(user_id)
        .fetch_one(pool)
        .await
}

/// Org slugs `user_id` reaches ([`reaches_org_sql`]), ordered by slug: the
/// WebDAV `/orgs` root, so it never enumerates every org on the instance.
pub async fn reachable_org_slugs(pool: &PgPool, user_id: Uuid) -> Result<Vec<String>, sqlx::Error> {
    let query = format!(
        "SELECT o.slug FROM organization o WHERE {} ORDER BY o.slug",
        reaches_org_sql("$1", "o.id")
    );
    sqlx::query_scalar::<_, String>(&query)
        .bind(user_id)
        .fetch_all(pool)
        .await
}

/// Where an assigned voice lives, for checking it against the request path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AssignedVoice {
    pub organization_id: Uuid,
    pub arrangement_id: Uuid,
}

/// The voice `voice_id`, if `user_id` holds a live part assignment for it;
/// `None` otherwise (no assignment, or something it hangs from is deleted).
pub async fn assigned_voice(
    pool: &PgPool,
    user_id: Uuid,
    voice_id: Uuid,
) -> Result<Option<AssignedVoice>, sqlx::Error> {
    let row = sqlx::query!(
        r#"SELECT a.organization_id, a.id AS arrangement_id
           FROM voice v
           JOIN arrangement a ON a.id = v.arrangement_id
           WHERE v.id = $2
             AND v.deleted_at IS NULL
             AND a.deleted_at IS NULL
             AND EXISTS (
                 SELECT 1 FROM part_assignment pa
                 JOIN collection_item ci ON ci.id = pa.collection_item_id
                 JOIN collection c ON c.id = ci.collection_id
                 WHERE pa.user_id = $1 AND pa.voice_id = v.id
                   AND ci.deleted_at IS NULL AND c.deleted_at IS NULL
             )"#,
        user_id,
        voice_id,
    )
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|r| AssignedVoice {
        organization_id: r.organization_id,
        arrangement_id: r.arrangement_id,
    }))
}

/// The organization of arrangement `arrangement_id`, if `user_id` holds a
/// live part assignment on at least one of its voices; `None` otherwise.
/// Such a user may see the arrangement (its summary over `/v1`, its folder
/// over WebDAV) but only the voices [`assigned_voice`] grants.
pub async fn assigned_arrangement(
    pool: &PgPool,
    user_id: Uuid,
    arrangement_id: Uuid,
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT a.organization_id
           FROM arrangement a
           WHERE a.id = $2
             AND a.deleted_at IS NULL
             AND EXISTS (
                 SELECT 1 FROM part_assignment pa
                 JOIN voice v ON v.id = pa.voice_id
                 JOIN collection_item ci ON ci.id = pa.collection_item_id
                 JOIN collection c ON c.id = ci.collection_id
                 WHERE pa.user_id = $1
                   AND v.arrangement_id = a.id
                   AND v.deleted_at IS NULL
                   AND ci.deleted_at IS NULL AND c.deleted_at IS NULL
             )"#,
        user_id,
        arrangement_id,
    )
    .fetch_optional(pool)
    .await
}

/// The organization of collection `collection_id`, if `user_id` holds a live
/// part assignment on one of its items; `None` otherwise (#123). Such a
/// restricted reader may see the collection (over `/v1` and WebDAV), but only
/// the items [`assigned_item`] grants. Live means the collection, the item,
/// its arrangement and the assigned voice, as the WebDAV collections tree has
/// always counted it.
pub async fn assigned_collection(
    pool: &PgPool,
    user_id: Uuid,
    collection_id: Uuid,
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT c.organization_id
           FROM collection c
           WHERE c.id = $2
             AND c.deleted_at IS NULL
             AND EXISTS (
                 SELECT 1 FROM part_assignment pa
                 JOIN collection_item ci ON ci.id = pa.collection_item_id
                 JOIN arrangement a ON a.id = ci.arrangement_id
                 JOIN voice v ON v.id = pa.voice_id
                 WHERE ci.collection_id = c.id AND pa.user_id = $1
                   AND ci.deleted_at IS NULL
                   AND a.deleted_at IS NULL
                   AND v.deleted_at IS NULL
             )"#,
        user_id,
        collection_id,
    )
    .fetch_optional(pool)
    .await
}

/// Where an assigned collection item lives, for checking it against the
/// request path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AssignedItem {
    pub organization_id: Uuid,
    pub collection_id: Uuid,
}

/// The collection item `item_id`, if `user_id` holds a live part assignment
/// on it (any voice); `None` otherwise. The same liveness as
/// [`assigned_collection`].
pub async fn assigned_item(
    pool: &PgPool,
    user_id: Uuid,
    item_id: Uuid,
) -> Result<Option<AssignedItem>, sqlx::Error> {
    let row = sqlx::query!(
        r#"SELECT c.organization_id, c.id AS collection_id
           FROM collection_item ci
           JOIN collection c ON c.id = ci.collection_id
           JOIN arrangement a ON a.id = ci.arrangement_id
           WHERE ci.id = $2
             AND ci.deleted_at IS NULL
             AND c.deleted_at IS NULL
             AND a.deleted_at IS NULL
             AND EXISTS (
                 SELECT 1 FROM part_assignment pa
                 JOIN voice v ON v.id = pa.voice_id
                 WHERE pa.collection_item_id = ci.id AND pa.user_id = $1
                   AND v.deleted_at IS NULL
             )"#,
        user_id,
        item_id,
    )
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|r| AssignedItem {
        organization_id: r.organization_id,
        collection_id: r.collection_id,
    }))
}

/// The organization of tag `tag_id`, if it is attached to an arrangement
/// `user_id` may read through a live part assignment
/// ([`assigned_arrangement`]'s condition); `None` otherwise (#123). A
/// restricted reader sees only such tags.
pub async fn assigned_tag(
    pool: &PgPool,
    user_id: Uuid,
    tag_id: Uuid,
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT t.organization_id
           FROM tag t
           WHERE t.id = $2
             AND t.deleted_at IS NULL
             AND EXISTS (
                 SELECT 1 FROM arrangement_tag at
                 JOIN arrangement a ON a.id = at.arrangement_id
                 JOIN voice v ON v.arrangement_id = a.id
                 JOIN part_assignment pa ON pa.voice_id = v.id
                 JOIN collection_item ci ON ci.id = pa.collection_item_id
                 JOIN collection c ON c.id = ci.collection_id
                 WHERE at.tag_id = t.id AND pa.user_id = $1
                   AND a.deleted_at IS NULL
                   AND v.deleted_at IS NULL
                   AND ci.deleted_at IS NULL AND c.deleted_at IS NULL
             )"#,
        user_id,
        tag_id,
    )
    .fetch_optional(pool)
    .await
}

/// SQL condition for the runtime-built tag list (`tag::list_for_org`): the
/// tag whose id is `tag_id` (a column) is attached to a live arrangement the
/// user bound at `user_param` holds a live part assignment on.
/// [`assigned_tag`]'s condition. Both arguments are fixed fragments from the
/// caller, never input.
pub(crate) fn live_assignment_on_tag_sql(user_param: &str, tag_id: &str) -> String {
    let on_arrangement = live_assignment_on_arrangement_sql(user_param, "a_tag.id");
    format!(
        "EXISTS (SELECT 1 FROM arrangement_tag at_live
                 JOIN arrangement a_tag ON a_tag.id = at_live.arrangement_id
                 WHERE at_live.tag_id = {tag_id} AND a_tag.deleted_at IS NULL
                   AND {on_arrangement})"
    )
}

/// SQL condition for the runtime-built collection list
/// (`collection::list_for_org`): the user bound at `user_param` holds a live
/// part assignment in the collection whose id is `collection_id` (a column).
/// [`assigned_collection`]'s condition; the list test opens every listed
/// collection through it, so the two cannot drift unnoticed. Both arguments
/// are fixed fragments from the caller, never input.
pub(crate) fn live_assignment_in_collection_sql(user_param: &str, collection_id: &str) -> String {
    format!(
        "EXISTS (SELECT 1 FROM part_assignment pa_live
                 JOIN collection_item ci_live ON ci_live.id = pa_live.collection_item_id
                 JOIN arrangement a_live ON a_live.id = ci_live.arrangement_id
                 JOIN voice v_live ON v_live.id = pa_live.voice_id
                 WHERE ci_live.collection_id = {collection_id} AND pa_live.user_id = {user_param}
                   AND ci_live.deleted_at IS NULL AND a_live.deleted_at IS NULL
                   AND v_live.deleted_at IS NULL)"
    )
}

/// SQL condition, for the runtime-built list queries
/// (`voice::list_for_arrangement`, `arrangement::list_for_org`): the user bound
/// at `user_param` (`$5`, say) holds a live part assignment on the voice whose
/// id is `voice_id` (a column such as `v.id`). The same liveness as
/// [`assigned_voice`], whose compile-time-checked query cannot share a string
/// with it; the list tests open every listed entry through [`assigned_voice`]
/// and [`assigned_arrangement`], so the two cannot drift unnoticed. Both
/// arguments are fixed fragments from the caller, never input.
pub(crate) fn live_assignment_on_voice_sql(user_param: &str, voice_id: &str) -> String {
    format!(
        "EXISTS (SELECT 1 FROM part_assignment pa_live
                 JOIN collection_item ci_live ON ci_live.id = pa_live.collection_item_id
                 JOIN collection c_live ON c_live.id = ci_live.collection_id
                 WHERE pa_live.user_id = {user_param} AND pa_live.voice_id = {voice_id}
                   AND ci_live.deleted_at IS NULL AND c_live.deleted_at IS NULL)"
    )
}

/// As [`live_assignment_on_voice_sql`], for an arrangement (a column such as
/// `a.id`): the user holds a live part assignment on one of its live voices,
/// [`assigned_arrangement`]'s condition.
pub(crate) fn live_assignment_on_arrangement_sql(user_param: &str, arrangement_id: &str) -> String {
    let on_voice = live_assignment_on_voice_sql(user_param, "v_live.id");
    format!(
        "EXISTS (SELECT 1 FROM voice v_live
                 WHERE v_live.arrangement_id = {arrangement_id} AND v_live.deleted_at IS NULL
                   AND {on_voice})"
    )
}

// ── the caller's parts (`GET /v1/me/parts`, #98) ─────────────────────────────

/// Sort allowlist for `GET /v1/me/parts`: wire name → SQL column. Every sort
/// is followed by organization name, collection name, position and id, so
/// pages are stable and the default reads as "per ensemble, per programme,
/// in running order". Unset times sort last in either direction, so
/// `acknowledgedAt:desc` starts with the latest acknowledgement.
pub const PARTS_SORT_ALLOWLIST: &[(&str, &str)] = &[
    ("organization", "organization_name"),
    ("collection", "collection_name"),
    ("position", "item_position"),
    ("notifiedAt", "notified_at"),
    ("acknowledgedAt", "acknowledged_at"),
];

/// The default sort for `GET /v1/me/parts`: organization name ascending
/// (then collection name and position, as for every sort).
pub const PARTS_DEFAULT_SORT: (&str, crate::listing::SortDirection) =
    ("organization_name", crate::listing::SortDirection::Asc);

/// Filter allowlist for `GET /v1/me/parts`.
pub const PARTS_FILTER_ALLOWLIST: &[&str] = &["organizationId", "collectionId", "acknowledged"];

/// Narrowing for [`list_parts`]; `None` means no filter.
#[derive(Debug, Clone, Copy, Default)]
pub struct PartFilters {
    pub organization_id: Option<Uuid>,
    pub collection_id: Option<Uuid>,
    /// `Some(true)`: only acknowledged parts; `Some(false)`: only the rest.
    pub acknowledged: Option<bool>,
}

/// One part the caller plays: a live assignment with everything a client
/// needs to show it and open it.
#[derive(Debug, Clone)]
pub struct Part {
    pub assignment_id: Uuid,
    pub organization_id: Uuid,
    pub organization_name: String,
    pub organization_slug: String,
    pub organization_accent_color: Option<String>,
    pub collection_id: Uuid,
    pub collection_name: String,
    pub collection_type: crate::domain::collection::CollectionType,
    pub item_id: Uuid,
    pub item_position: i32,
    pub item_label: String,
    pub arrangement_id: Uuid,
    pub arrangement_title: String,
    pub voice_id: Uuid,
    pub voice_name: String,
    pub voice_instrument_ids: Vec<Uuid>,
    pub files: Vec<PartFile>,
    pub notified_at: Option<chrono::DateTime<chrono::Utc>>,
    pub acknowledged_at: Option<chrono::DateTime<chrono::Utc>>,
}

/// One stored file of a part.
///
/// Every upload, replacement and restore makes a new `File` row, so the id
/// stands for the content: a known id never needs to be fetched again.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(as = MyPartFile)]
pub struct PartFile {
    /// Stands for the content: a replaced file has another id.
    pub id: Uuid,
    /// File name without extension.
    pub name: String,
    pub format: crate::domain::file::FileFormat,
    pub mime_type: String,
    /// In bytes. `null` while the content is not known to be stored
    /// completely, or is empty: do not fetch the file yet, and keep what it
    /// replaces.
    pub size: Option<i64>,
}

/// A page of the caller's parts.
#[derive(Debug, Clone)]
pub struct PartsPage {
    pub parts: Vec<Part>,
    pub total: i64,
    /// Changes when anything in the whole filtered list does.
    pub revision: String,
}

/// The caller's live parts, bound as `$1` (user) and `$2..$4` (filters). The
/// page and its revision are both made from this one text, so the revision
/// covers every column a page shows.
const LIVE_PARTS: &str = r#"
    SELECT
        pa.id AS assignment_id, pa.notified_at, pa.acknowledged_at,
        o.id AS organization_id, o.name AS organization_name, o.slug AS organization_slug,
        o.accent_color AS organization_accent_color,
        c.id AS collection_id, c.name AS collection_name, c.type AS collection_type,
        ci.id AS item_id, ci.position AS item_position, ci.label AS item_label,
        a.id AS arrangement_id, a.title AS arrangement_title,
        v.id AS voice_id, v.name AS voice_name,
        ARRAY(SELECT vi.instrument_id FROM voice_instrument vi
              WHERE vi.voice_id = v.id ORDER BY vi.position) AS voice_instrument_ids,
        (SELECT coalesce(jsonb_agg(jsonb_build_object(
                    'id', f.id, 'name', f.name, 'format', f.format,
                    'mimeType', f.mime_type, 'size', f.size)
                    ORDER BY f.name, f.format, f.id), '[]'::jsonb)
         FROM file f WHERE f.voice_id = v.id AND f.deleted_at IS NULL) AS files
    FROM part_assignment pa
    JOIN collection_item ci ON ci.id = pa.collection_item_id
    JOIN collection c ON c.id = ci.collection_id
    JOIN voice v ON v.id = pa.voice_id
    JOIN arrangement a ON a.id = v.arrangement_id
    JOIN organization o ON o.id = a.organization_id
    WHERE pa.user_id = $1
      AND ci.deleted_at IS NULL AND c.deleted_at IS NULL
      AND v.deleted_at IS NULL AND a.deleted_at IS NULL
      AND ($2::uuid IS NULL OR o.id = $2)
      AND ($3::uuid IS NULL OR c.id = $3)
      AND ($4::bool IS NULL OR (pa.acknowledged_at IS NOT NULL) = $4)
"#;

/// A page of `user_id`'s live part assignments across every organization,
/// members' and guests' alike, with their files, and the total.
///
/// "Live" is exactly [`assigned_voice`]'s condition (collection item,
/// collection, voice and arrangement not deleted), and the organization is
/// the arrangement's, as there: every listed part opens through
/// `require_voice_reader_v1`. `sort_column` must come from
/// [`PARTS_SORT_ALLOWLIST`].
///
/// The page and the revision are read in one snapshot: were a part removed
/// between them, a client could take a shifted page for a complete one.
pub async fn list_parts(
    pool: &PgPool,
    user_id: Uuid,
    filters: PartFilters,
    sort_column: &str,
    sort_direction: crate::listing::SortDirection,
    limit: i64,
    offset: i64,
) -> Result<PartsPage, sqlx::Error> {
    use sqlx::Row as _;
    let direction = sort_direction.as_sql();
    let mut tx = pool.begin().await?;
    sqlx::query!("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;

    // Dynamic ORDER BY over allowlisted, fixed fragments only (see
    // `arrangement::list_for_org` for why this is injection-safe).
    let query = format!(
        "SELECT * FROM ({LIVE_PARTS}) p
         ORDER BY {sort_column} {direction} NULLS LAST,
                  organization_name, collection_name, item_position, assignment_id
         LIMIT $5 OFFSET $6"
    );
    let rows = sqlx::query(&query)
        .bind(user_id)
        .bind(filters.organization_id)
        .bind(filters.collection_id)
        .bind(filters.acknowledged)
        .bind(limit)
        .bind(offset)
        .fetch_all(&mut *tx)
        .await?;
    // Fixed text; not a macro only because it shares LIVE_PARTS.
    let whole = format!(
        "SELECT count(*) AS total,
                md5(coalesce(string_agg(p::text, E'\\n' ORDER BY p.assignment_id), '')) AS revision
         FROM ({LIVE_PARTS}) p"
    );
    let whole = sqlx::query(&whole)
        .bind(user_id)
        .bind(filters.organization_id)
        .bind(filters.collection_id)
        .bind(filters.acknowledged)
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;

    let parts = rows
        .into_iter()
        .map(|row| {
            let files: sqlx::types::Json<Vec<PartFile>> = row.try_get("files")?;
            Ok(Part {
                assignment_id: row.try_get("assignment_id")?,
                organization_id: row.try_get("organization_id")?,
                organization_name: row.try_get("organization_name")?,
                organization_slug: row.try_get("organization_slug")?,
                organization_accent_color: row.try_get("organization_accent_color")?,
                collection_id: row.try_get("collection_id")?,
                collection_name: row.try_get("collection_name")?,
                collection_type: row.try_get("collection_type")?,
                item_id: row.try_get("item_id")?,
                item_position: row.try_get("item_position")?,
                item_label: row.try_get("item_label")?,
                arrangement_id: row.try_get("arrangement_id")?,
                arrangement_title: row.try_get("arrangement_title")?,
                voice_id: row.try_get("voice_id")?,
                voice_name: row.try_get("voice_name")?,
                voice_instrument_ids: row.try_get("voice_instrument_ids")?,
                files: files.0,
                notified_at: row.try_get("notified_at")?,
                acknowledged_at: row.try_get("acknowledged_at")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;

    Ok(PartsPage {
        parts,
        total: whole.try_get("total")?,
        revision: whole.try_get("revision")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn staff_read_everything_whatever_the_setting() {
        for role in [Role::Owner, Role::Archivist, Role::Conductor] {
            assert_eq!(scope_for(Some(role), false), ReadScope::Staff);
            assert_eq!(scope_for(Some(role), true), ReadScope::Staff);
        }
    }

    #[test]
    fn musicians_read_the_archive_only_when_the_org_opens_it() {
        assert_eq!(
            scope_for(Some(Role::Musician), false),
            ReadScope::Restricted
        );
        assert_eq!(scope_for(Some(Role::Musician), true), ReadScope::Archive);
        assert!(ReadScope::Archive.reads_everything());
        assert!(!ReadScope::Restricted.reads_everything());
    }

    #[test]
    fn guests_are_never_widened_by_the_setting() {
        assert_eq!(scope_for(None, false), ReadScope::Restricted);
        assert_eq!(scope_for(None, true), ReadScope::Restricted);
    }

    #[test]
    fn a_system_admin_acts_as_owner_in_every_org() {
        assert_eq!(role_with_admin(None, true), Some(Role::Owner));
        assert_eq!(
            role_with_admin(Some(Role::Musician), true),
            Some(Role::Owner)
        );
        assert_eq!(role_with_admin(None, false), None);
        assert_eq!(
            role_with_admin(Some(Role::Conductor), false),
            Some(Role::Conductor)
        );
    }

    #[test]
    fn only_staff_annotate_voices_they_are_not_assigned_to() {
        assert!(ReadScope::Staff.annotates_any_voice());
        assert!(!ReadScope::Archive.annotates_any_voice());
        assert!(!ReadScope::Restricted.annotates_any_voice());
    }
}
