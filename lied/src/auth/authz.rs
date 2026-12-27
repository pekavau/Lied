//! Authorization helpers enforcing the docs/design.md Permission matrix.
//!
//! Issue #5 (Org/User/Membership management) is the first item to need
//! authorization beyond "is there a logged-in user" — every later phase-1
//! item that gates a route by org role reuses these helpers, so the shape
//! is deliberately generic rather than copy-pasted per handler.
//!
//! Two checks, matching the two halves of docs/design.md's authorization model:
//! - **Instance-level**: [`require_system_admin`] — `User.is_system_admin`
//!   short-circuits instance ops (org/user provisioning). There is no
//!   "system-wide role" beyond this single boolean.
//! - **Org-scoped**: [`require_org_role`] — looks up the caller's
//!   `Membership` in the target org and checks its `role` against a
//!   minimum-seniority threshold using the Permission matrix's column
//!   ordering (`owner` > `archivist`/`conductor` > `musician`, *not* a
//!   single total order — see [`Role::at_least`] for why a closed
//!   `matches!` table is used instead of a numeric rank).
//!
//! Both are plain `async fn`s taking the already-resolved [`BearerOrSession`]
//! (or [`AuthSession`]) plus an org id, rather than a custom extractor, so a
//! handler can resolve the *target* org id from a path/body param first
//! (often only known after the request is partially parsed) and call the
//! check inline — an extractor would have to guess at a fixed param name.

use uuid::Uuid;

use crate::auth::extractors::{AuthSession, BearerOrSession};
use crate::auth::jwt::TokenScope;
use crate::domain::access::{self, ReadScope};
use crate::domain::membership::{self, Role};
use crate::domain::user::User;
use crate::error::AppError;
use crate::state::AppState;

impl Role {
    /// Whether this role meets or exceeds `minimum` for the *single*
    /// "manage members & roles" capability, which per the Permission matrix
    /// is `owner`-only. Phase 1 has exactly one ordered capability tier
    /// (owner > everyone else) plus several capabilities shared by
    /// {owner, archivist} or {owner, archivist, conductor} that are NOT a
    /// strict chain (e.g. archivist can manage tags but conductor cannot,
    /// while conductor can do global annotations but archivist cannot) — so
    /// a single numeric rank would misrepresent the matrix. This helper
    /// covers the owner-only chain; other capability checks should match
    /// docs/design.md's Permission matrix table directly with a `matches!` rather
    /// than extending this into a general lattice.
    pub fn at_least(&self, minimum: Role) -> bool {
        match minimum {
            Role::Owner => *self == Role::Owner,
            Role::Archivist => matches!(self, Role::Owner | Role::Archivist),
            Role::Conductor => matches!(self, Role::Owner | Role::Conductor),
            Role::Musician => true,
        }
    }
}

/// Require the authenticated user to be `is_system_admin`. Used by instance-
/// level operations (docs/design.md: "create/delete Organizations, create/delete
/// Users"). Returns the user on success; `403 Forbidden` Problem Details
/// otherwise (not `404`, even though it also hides existence — per docs/design.md
/// the matrix violation itself, not resource existence, is the point).
pub fn require_system_admin(user: &User) -> Result<(), AppError> {
    if user.is_system_admin {
        Ok(())
    } else {
        Err(AppError::Forbidden)
    }
}

/// Require the authenticated user to hold a `Membership` in `organization_id`
/// with a role satisfying `Role::at_least(minimum)`. `is_system_admin`
/// short-circuits to success regardless of membership (docs/design.md:
/// "`is_system_admin` short-circuits instance ops" — extended here to org
/// ops too, since an instance admin must be able to fix any org's broken
/// membership state, e.g. a wiped-out owner). Returns the caller's
/// `Membership` on success (handlers often need it, e.g. to forbid a
/// non-owner from editing their own role) or `403 Forbidden`.
pub async fn require_org_role(
    state: &AppState,
    user: &User,
    organization_id: Uuid,
    minimum: Role,
) -> Result<Option<membership::Membership>, AppError> {
    if user.is_system_admin {
        return Ok(None);
    }

    let found = membership::find_by_user_and_org(&state.db, user.id, organization_id)
        .await
        .map_err(AppError::from)?;

    match found {
        Some(m) if m.role.at_least(minimum) => Ok(Some(m)),
        _ => Err(AppError::Forbidden),
    }
}

/// Convenience wrapper over [`require_org_role`] for `/v1` handlers already
/// holding a [`BearerOrSession`].
pub async fn require_org_role_v1(
    state: &AppState,
    auth: &BearerOrSession,
    organization_id: Uuid,
    minimum: Role,
) -> Result<Option<membership::Membership>, AppError> {
    require_org_role(state, &auth.user, organization_id, minimum).await
}

/// The caller's [`ReadScope`] in `organization_id`: [`access::read_scope`],
/// which reads a system admin as staff (owner-equivalent,
/// [`access::role_with_admin`], #124). A missing organization reads as
/// staff for a system admin (the handler then answers `404`) and as
/// [`ReadScope::Restricted`] for anyone else (whose assignment checks refuse
/// with `403`, so a non-member learns nothing about which orgs exist). Every
/// `/v1` archive reader, collections, items, tags and assignments included,
/// goes through here.
async fn caller_scope(
    state: &AppState,
    auth: &BearerOrSession,
    organization_id: Uuid,
) -> Result<ReadScope, AppError> {
    // A device reads its user's own parts and no more (#147).
    if auth.scope == TokenScope::Device {
        return Ok(ReadScope::Restricted);
    }
    // `read_scope` already raises a system admin to staff in an existing org
    // (`access::role_with_admin`). For a missing org a system admin still
    // proceeds, so the handler answers `404` as it would for an owner.
    Ok(access::read_scope(&state.db, organization_id, auth.user.id)
        .await?
        .unwrap_or(if auth.user.is_system_admin {
            ReadScope::Staff
        } else {
            ReadScope::Restricted
        }))
}

/// Require the caller to be a member of `organization_id` (any role) or a
/// system admin, and return their [`ReadScope`]: for the org-wide archive
/// lists (arrangements, a piece's voices), which a
/// [`ReadScope::Restricted`] member sees filtered to their assignments
/// (#119) and a guest not at all.
pub async fn require_archive_lister_v1(
    state: &AppState,
    auth: &BearerOrSession,
    organization_id: Uuid,
) -> Result<ReadScope, AppError> {
    require_org_role_v1(state, auth, organization_id, Role::Musician).await?;
    caller_scope(state, auth, organization_id).await
}

/// Require the caller to read arrangement `arrangement_id` of
/// `organization_id`, and return their [`ReadScope`]:
///
/// - staff, a system admin, or an [`ReadScope::Archive`] musician read every
///   arrangement;
/// - a [`ReadScope::Restricted`] reader (a musician of an org that keeps its
///   archive closed, or a guest) reads one only while holding a live part
///   assignment on one of its voices ([`access::assigned_arrangement`]), and
///   gets its summary.
///
/// Anything else is `403`, whether or not the arrangement exists, so a
/// restricted reader learns nothing about the org's other repertoire.
pub async fn require_arrangement_reader_v1(
    state: &AppState,
    auth: &BearerOrSession,
    organization_id: Uuid,
    arrangement_id: Uuid,
) -> Result<ReadScope, AppError> {
    let scope = caller_scope(state, auth, organization_id).await?;
    if scope.reads_everything() {
        return Ok(scope);
    }
    match access::assigned_arrangement(&state.db, auth.user.id, arrangement_id).await? {
        Some(org) if org == organization_id => Ok(scope),
        _ => Err(AppError::Forbidden),
    }
}

/// Require the caller to read voice `voice_id` (and its files) of
/// `arrangement_id` in `organization_id`: as
/// [`require_arrangement_reader_v1`], except that a
/// [`ReadScope::Restricted`] reader needs a live part assignment on exactly
/// this voice ([`access::assigned_voice`]). Anything else is `403`, existing
/// or not.
pub async fn require_voice_reader_v1(
    state: &AppState,
    auth: &BearerOrSession,
    organization_id: Uuid,
    arrangement_id: Uuid,
    voice_id: Uuid,
) -> Result<ReadScope, AppError> {
    let scope = caller_scope(state, auth, organization_id).await?;
    if scope.reads_everything() {
        return Ok(scope);
    }
    match access::assigned_voice(&state.db, auth.user.id, voice_id).await? {
        Some(found)
            if found.organization_id == organization_id
                && found.arrangement_id == arrangement_id =>
        {
            Ok(scope)
        }
        _ => Err(AppError::Forbidden),
    }
}

/// Require the caller to read the full score of an arrangement in
/// `organization_id`: staff, a system admin, or an [`ReadScope::Archive`]
/// musician. A restricted reader never reads a score, assigned or not, as
/// over WebDAV. `403` otherwise.
pub async fn require_score_reader_v1(
    state: &AppState,
    auth: &BearerOrSession,
    organization_id: Uuid,
) -> Result<ReadScope, AppError> {
    let scope = caller_scope(state, auth, organization_id).await?;
    if scope.reads_everything() {
        Ok(scope)
    } else {
        Err(AppError::Forbidden)
    }
}

/// Require the caller to read collection `collection_id` of
/// `organization_id` (its summary, items list, sections, label choices), and
/// return their [`ReadScope`] (#123):
///
/// - a member (or system admin) who [`ReadScope::reads_everything`] reads
///   every collection;
/// - a [`ReadScope::Restricted`] member reads one only while holding a live
///   part assignment in it ([`access::assigned_collection`]), as the WebDAV
///   collections tree shows it;
/// - a guest reads no collection on `/v1` (their parts are
///   `GET /v1/me/parts`).
///
/// A restricted refusal is `403` whether or not the collection exists.
pub async fn require_collection_reader_v1(
    state: &AppState,
    auth: &BearerOrSession,
    organization_id: Uuid,
    collection_id: Uuid,
) -> Result<ReadScope, AppError> {
    let scope = require_archive_lister_v1(state, auth, organization_id).await?;
    if scope.reads_everything() {
        return Ok(scope);
    }
    match access::assigned_collection(&state.db, auth.user.id, collection_id).await? {
        Some(org) if org == organization_id => Ok(scope),
        _ => Err(AppError::Forbidden),
    }
}

/// Require the caller to read item `item_id` of `collection_id` in
/// `organization_id`: as [`require_collection_reader_v1`], except that a
/// [`ReadScope::Restricted`] member needs a live part assignment on exactly
/// this item ([`access::assigned_item`]). `403` otherwise, existing or not.
pub async fn require_collection_item_reader_v1(
    state: &AppState,
    auth: &BearerOrSession,
    organization_id: Uuid,
    collection_id: Uuid,
    item_id: Uuid,
) -> Result<ReadScope, AppError> {
    let scope = require_archive_lister_v1(state, auth, organization_id).await?;
    if scope.reads_everything() {
        return Ok(scope);
    }
    match access::assigned_item(&state.db, auth.user.id, item_id).await? {
        Some(found)
            if found.organization_id == organization_id && found.collection_id == collection_id =>
        {
            Ok(scope)
        }
        _ => Err(AppError::Forbidden),
    }
}

/// Require the caller to read tag `tag_id` of `organization_id`: a member who
/// [`ReadScope::reads_everything`] reads every tag; a
/// [`ReadScope::Restricted`] member only a tag on an arrangement they may
/// read ([`access::assigned_tag`], #123). `403` otherwise, existing or not.
pub async fn require_tag_reader_v1(
    state: &AppState,
    auth: &BearerOrSession,
    organization_id: Uuid,
    tag_id: Uuid,
) -> Result<ReadScope, AppError> {
    let scope = require_archive_lister_v1(state, auth, organization_id).await?;
    if scope.reads_everything() {
        return Ok(scope);
    }
    match access::assigned_tag(&state.db, auth.user.id, tag_id).await? {
        Some(org) if org == organization_id => Ok(scope),
        _ => Err(AppError::Forbidden),
    }
}

/// Which coverage a caller is entitled to see.
///
/// The view and the authorization are the same decision — a principal is not
/// "allowed to see coverage" in general, they are allowed to see *their
/// section's* — so resolving them together makes the narrower view impossible
/// to forget at a call site.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoverageScope {
    /// Every voice of every piece: staff and system admins.
    FullProgram,
    /// Only these instruments: a principal's own `principal_instrument_ids`.
    Section(Vec<Uuid>),
}

/// Resolve the caller's coverage scope, or `403`.
///
/// This is the one non-staff-facing view phase 2 adds (docs/design.md, Phase 2 cut):
/// a `musician` with `is_principal` may read their section's coverage and
/// nothing else. A plain musician, and a non-member, get `403`.
///
/// Two deliberate edges:
///   * a principal with **no** `principal_instrument_ids` gets
///     `Section(vec![])` — an empty report, not an error. "Your section has no
///     instruments configured" is a true answer they can act on; a 403 would
///     send them to complain to the wrong person.
///   * staff who are *also* principals get [`CoverageScope::FullProgram`]. The
///     wider view is the one they are entitled to, and silently narrowing it
///     would make an archivist think their programme were smaller than it is.
pub async fn require_coverage_viewer_v1(
    state: &AppState,
    auth: &BearerOrSession,
    organization_id: Uuid,
) -> Result<CoverageScope, AppError> {
    coverage_scope_for(state, &auth.user, organization_id).await
}

/// The coverage scope rule itself, over a plain [`User`] so **both** surfaces
/// use it: `/v1` through [`require_coverage_viewer_v1`], the console through its
/// session user. Two implementations of one permission rule is what the shared
/// `file_service` (#32) and the shared index cap (#34) were extracted to
/// prevent; a rule that gains a staff-equivalent role must gain it once.
pub async fn coverage_scope_for(
    state: &AppState,
    user: &User,
    organization_id: Uuid,
) -> Result<CoverageScope, AppError> {
    if user.is_system_admin {
        return Ok(CoverageScope::FullProgram);
    }
    let found = membership::find_by_user_and_org(&state.db, user.id, organization_id)
        .await
        .map_err(AppError::from)?;
    match found {
        Some(m) if m.role.is_staff() => Ok(CoverageScope::FullProgram),
        Some(m) if m.is_principal => Ok(CoverageScope::Section(m.principal_instrument_ids)),
        _ => Err(AppError::Forbidden),
    }
}

/// Require the caller to be able to **build/edit collections** in the org
/// (docs/design.md Permission matrix: `owner`, `archivist`, *or* `conductor`). This
/// is not a single `at_least` threshold — archivist and conductor are
/// incomparable — so it delegates to [`Role::can_build_collections`], the one
/// place that matrix row lives (shared with the `/admin` console gate).
/// `is_system_admin` short-circuits, as with [`require_org_role`]. Returns
/// `403 Forbidden` otherwise (e.g. a `musician`).
pub async fn require_collection_editor_v1(
    state: &AppState,
    auth: &BearerOrSession,
    organization_id: Uuid,
) -> Result<(), AppError> {
    require_org_capability_v1(state, auth, organization_id, Role::can_build_collections).await
}

/// Require the caller's role in the org to satisfy `capability` — one of the
/// permission-matrix predicates on [`Role`] (`is_staff`,
/// `can_author_global_annotations`, …). For matrix rows that are not a single
/// `at_least` threshold, because archivist and conductor are incomparable.
/// `is_system_admin` short-circuits, as with [`require_org_role`]. A
/// non-member, or a member whose role fails the predicate, gets
/// `403 Forbidden`.
pub async fn require_org_capability_v1(
    state: &AppState,
    auth: &BearerOrSession,
    organization_id: Uuid,
    capability: fn(Role) -> bool,
) -> Result<(), AppError> {
    if auth.user.is_system_admin {
        return Ok(());
    }
    let found = membership::find_by_user_and_org(&state.db, auth.user.id, organization_id)
        .await
        .map_err(AppError::from)?;
    match found {
        Some(m) if capability(m.role) => Ok(()),
        _ => Err(AppError::Forbidden),
    }
}

/// Convenience wrapper over [`require_org_role`] for `/admin` handlers
/// already holding an [`AuthSession`].
pub async fn require_org_role_admin(
    state: &AppState,
    auth: &AuthSession,
    organization_id: Uuid,
    minimum: Role,
) -> Result<Option<membership::Membership>, AppError> {
    require_org_role(state, &auth.0, organization_id, minimum).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owner_meets_every_threshold() {
        assert!(Role::Owner.at_least(Role::Owner));
        assert!(Role::Owner.at_least(Role::Archivist));
        assert!(Role::Owner.at_least(Role::Conductor));
        assert!(Role::Owner.at_least(Role::Musician));
    }

    #[test]
    fn musician_only_meets_musician_threshold() {
        assert!(!Role::Musician.at_least(Role::Owner));
        assert!(!Role::Musician.at_least(Role::Archivist));
        assert!(!Role::Musician.at_least(Role::Conductor));
        assert!(Role::Musician.at_least(Role::Musician));
    }

    #[test]
    fn archivist_and_conductor_are_incomparable() {
        // Neither role satisfies the other's threshold — confirms this is
        // not a single total order, per the doc comment on `at_least`.
        assert!(!Role::Archivist.at_least(Role::Conductor));
        assert!(!Role::Conductor.at_least(Role::Archivist));
    }

    #[test]
    fn require_system_admin_rejects_non_admin() {
        let user = User {
            id: Uuid::now_v7(),
            slug: "alice".to_string(),
            username: "alice".to_string(),
            email: None,
            display_name: "Alice".to_string(),
            is_system_admin: false,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
            created_by: None,
        };
        assert!(matches!(
            require_system_admin(&user),
            Err(AppError::Forbidden)
        ));
    }

    #[test]
    fn require_system_admin_accepts_admin() {
        let user = User {
            id: Uuid::now_v7(),
            slug: "admin".to_string(),
            username: "admin".to_string(),
            email: None,
            display_name: "Admin".to_string(),
            is_system_admin: true,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
            created_by: None,
        };
        assert!(require_system_admin(&user).is_ok());
    }
}
