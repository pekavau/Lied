//! A file's older versions: which there are, reading one, bringing one back
//! (#117). Called by both the `/v1` tree and the console.
//!
//! Replacing a file soft-deletes its row and overwrites its object, and bucket
//! versioning (#59) keeps the overwritten content for
//! `LIED_S3_VERSION_RETENTION_DAYS`. A **version** here is such a row, together
//! with the object version it recorded. The two sides are joined on every
//! read, because the store drops old versions on its own schedule: the rows
//! alone cannot say what is still there.

use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::domain::audit_log::{audit, AuditContext};
use crate::domain::file;
use crate::file_service::{self, Stored, UnstoredWrite, UploadError};
use crate::state::AppState;
use crate::storage;

/// One version of a file whose content can still be read.
#[derive(Debug, Clone)]
pub struct Version {
    /// The `File` row that stood for this content.
    pub id: Uuid,
    pub mime_type: String,
    /// `None` if the store no longer answers for the current file's size.
    pub size: Option<u64>,
    pub created_at: DateTime<Utc>,
    pub created_by: Option<Uuid>,
    pub created_by_name: Option<String>,
    /// The live file of the slot. At most one version is; none if the file
    /// was deleted.
    pub is_current: bool,
    /// A current file whose content is not the one on top in the store:
    /// something else was stored at its key. Restoring it puts it right.
    pub is_buried: bool,
    /// When the content is given up for good. `None` for content that is not
    /// superseded, and when old versions are kept forever.
    pub expires_at: Option<DateTime<Utc>>,
    /// Where the content is. The object version is `None` only for a current
    /// file that never recorded one.
    pub key: String,
    pub storage_version_id: Option<String>,
}

#[derive(thiserror::Error, Debug)]
pub enum RestoreError {
    /// Not a version of this file, or its content is no longer kept.
    #[error("this version is no longer available")]
    Gone,
    #[error("this version is the current file")]
    AlreadyCurrent,
    /// Another write to the same file got in first.
    #[error("the file changed while the version was being restored")]
    Changed,
    #[error(transparent)]
    Write(UploadError),
}

/// A restored version: the new live file and what it took the place of.
#[derive(Debug)]
pub struct Restored {
    pub stored: Stored,
    pub replaced: Option<Uuid>,
}

/// Sort allowlist for the version lists: wire name → column.
pub const SORT_ALLOWLIST: &[(&str, &str)] = &[("createdAt", "created_at")];

/// The order of [`list`]: newest first. The OpenAPI description must name it;
/// `sort_and_filter_docs_match_the_allowlists` checks that it does.
pub const DEFAULT_SORT: (&str, crate::listing::SortDirection) =
    ("created_at", crate::listing::SortDirection::Desc);

fn audit_payload(version_id: Uuid, restored: &Restored) -> serde_json::Value {
    serde_json::json!({
        "restoredFrom": version_id,
        "replaced": restored.replaced,
        "name": restored.stored.file.name,
        "key": restored.stored.key,
        "bytes": restored.stored.bytes,
    })
}

/// When content superseded at `superseded_at` is given up; `None` if never
/// (`retention_days` 0).
fn expiry(superseded_at: DateTime<Utc>, retention_days: u32) -> Option<DateTime<Utc>> {
    if retention_days == 0 {
        return None;
    }
    superseded_at.checked_add_signed(chrono::Duration::days(i64::from(retention_days)))
}

/// Whether the window that ends at `expires_at` is over.
fn is_past(expires_at: Option<DateTime<Utc>>, now: DateTime<Utc>) -> bool {
    expires_at.is_some_and(|at| at <= now)
}

/// Every version of `file`'s slot whose content is still kept, newest first.
/// `file` may be the live file, one it replaced, or a deleted one.
///
/// Content past the retention window is left out even while the store still
/// has it: the store cleans up in its own time, and what is offered must not
/// vanish between the list and the restore.
pub async fn list(state: &AppState, file: &file::File) -> Result<Vec<Version>, UploadError> {
    let slugs = file::resolve_path_slugs(&state.db, file.arrangement_id, file.voice_id)
        .await?
        .ok_or(UploadError::NotFound)?;
    let rows = file::list_slot(&state.db, file).await?;

    // One slot is one key, except that images of different types (`png`,
    // `jpg`) share a slot and not a key.
    let mut held: std::collections::HashMap<String, Vec<storage::HeldVersion>> =
        std::collections::HashMap::new();
    // Rows come newest first: the first one at a key is the last stored there.
    let mut seen = std::collections::HashSet::new();
    let recorded_ids: Vec<(Uuid, String)> = rows
        .iter()
        .filter_map(|r| Some((r.id, r.storage_version_id.clone()?)))
        .collect();
    let mut versions = Vec::new();
    let now = Utc::now();
    for row in rows {
        let Some((_, ext)) = file::format_and_ext_for_mime(&row.mime_type) else {
            continue;
        };
        let key = file::derived_key(
            &slugs.org_slug,
            &slugs.arrangement_slug,
            slugs.voice_slug.as_deref(),
            &file.name,
            ext,
        );
        if !held.contains_key(&key) {
            let listed = storage::list_versions(&state.s3, &state.config.s3_bucket, &key)
                .await
                .map_err(|e| UploadError::Storage(e.to_string()))?;
            held.insert(key.clone(), listed);
        }
        let at_key = held.get(&key).map(Vec::as_slice).unwrap_or_default();
        let is_current = row.deleted_at.is_none();
        let is_last_at_key = seen.insert(key.clone());
        let recorded = row
            .storage_version_id
            .as_ref()
            .and_then(|id| at_key.iter().find(|v| v.version_id == *id));
        let retention_days = state.config.s3_version_retention_days;
        let expires =
            |c: &storage::HeldVersion| c.superseded_at.and_then(|at| expiry(at, retention_days));
        let recorded = recorded.filter(|c| !is_past(expires(c), now));
        let content = match recorded {
            Some(content) => Some(content),
            // The live file is always listed: what it serves is what is on top.
            None if is_current => at_key.iter().find(|v| v.superseded_at.is_none()),
            // A file deleted before versions were recorded, or whose bucket
            // was rebuilt from a backup: nothing was stored over it since, so
            // it is still on top, unless that is known to be another file's.
            None if is_last_at_key => match at_key.iter().find(|v| v.superseded_at.is_none()) {
                Some(top) if !is_anothers(state, &recorded_ids, row.id, top).await? => Some(top),
                _ => continue,
            },
            None => continue,
        };
        let is_buried = is_current && content.is_some_and(|c| c.superseded_at.is_some());
        let expires_at = content.and_then(expires);
        versions.push(Version {
            id: row.id,
            mime_type: row.mime_type,
            size: content.map(|c| c.size),
            created_at: row.created_at,
            created_by: row.created_by,
            created_by_name: row.created_by_name,
            is_current,
            is_buried,
            expires_at,
            storage_version_id: content.map(|c| c.version_id.clone()),
            key,
        });
    }
    Ok(versions)
}

/// Whether `top` is recorded for a file other than `id`. `null` names one
/// object per key, so there only the files of this slot (`recorded`) count.
async fn is_anothers(
    state: &AppState,
    recorded: &[(Uuid, String)],
    id: Uuid,
    top: &storage::HeldVersion,
) -> Result<bool, sqlx::Error> {
    if top.version_id == storage::PRE_VERSIONING {
        return Ok(recorded
            .iter()
            .any(|(other, version)| *other != id && *version == top.version_id));
    }
    file::is_version_of_another(&state.db, id, &top.version_id).await
}

/// One version of `file`'s slot, if its content is still kept.
pub async fn find(
    state: &AppState,
    file: &file::File,
    version_id: Uuid,
) -> Result<Option<Version>, UploadError> {
    Ok(list(state, file)
        .await?
        .into_iter()
        .find(|v| v.id == version_id))
}

/// Make an older version of `file` the current one again. Works like a
/// replacement: a new `File` row takes over from the live one (or fills the
/// slot of a deleted file) and the old content is copied on top, so what was
/// current becomes a version in turn and the restore can itself be undone.
///
/// The new row is the restored version's in everything but its id, time and
/// author: provenance and conversion quality describe the content.
///
/// Runs, and is audited, in a task of its own: the server drops a request
/// whose client has gone, and between the row swap and the copy that would
/// leave a live file with the wrong content.
pub async fn restore(
    state: &AppState,
    file: &file::File,
    version_id: Uuid,
    by: AuditContext,
) -> Result<Restored, RestoreError> {
    let (state, file) = (state.clone(), file.clone());
    let task = tokio::spawn(async move {
        let restored = do_restore(&state, &file, version_id, by.actor_user_id).await?;
        audit(
            &state.db,
            &by,
            "file.restore_version",
            "file",
            Some(restored.stored.file.id),
            audit_payload(version_id, &restored),
        )
        .await;
        Ok(restored)
    });
    task.await.unwrap_or_else(|error| {
        Err(RestoreError::Write(UploadError::Storage(format!(
            "the restore was cut short: {error}"
        ))))
    })
}

async fn do_restore(
    state: &AppState,
    file: &file::File,
    version_id: Uuid,
    restored_by: Option<Uuid>,
) -> Result<Restored, RestoreError> {
    let write = RestoreError::Write;
    let version = find(state, file, version_id)
        .await
        .map_err(write)?
        .ok_or(RestoreError::Gone)?;
    if version.is_current && !version.is_buried {
        return Err(RestoreError::AlreadyCurrent);
    }
    let object_version = version.storage_version_id.ok_or(RestoreError::Gone)?;
    let source = file::find_by_id_including_deleted(&state.db, version.id)
        .await
        .map_err(|e| write(e.into()))?
        .ok_or(RestoreError::Gone)?;
    let live = file::find_by_location(
        &state.db,
        source.arrangement_id,
        source.voice_id,
        &source.name,
        source.format,
    )
    .await
    .map_err(|e| write(e.into()))?;

    let new_id = Uuid::now_v7();
    let new = file::NewFile {
        arrangement_id: source.arrangement_id,
        voice_id: source.voice_id,
        name: &source.name,
        format: source.format,
        mime_type: &source.mime_type,
        derived_from_file_id: source.derived_from_file_id,
        conversion_quality: source.conversion_quality,
        created_by: restored_by,
    };
    file_service::keep_versions_before(state, live.as_ref(), &new).await;
    let created = match &live {
        Some(old) => file::replace(&state.db, old.id, new_id, new).await,
        None => file::create(&state.db, new_id, new, state.config.max_files_per_voice).await,
    }
    .map_err(|e| match e {
        file::FileError::ReplaceTargetGone | file::FileError::Duplicate => RestoreError::Changed,
        other => write(file_service::map_file_error(other)),
    })?;

    match storage::restore_version(
        &state.s3,
        &state.config.s3_bucket,
        &version.key,
        &object_version,
        &source.mime_type,
    )
    .await
    {
        Ok(version_id) => {
            let bytes = match version.size {
                Some(size) => size,
                None => storage::head_object(&state.s3, &state.config.s3_bucket, &version.key)
                    .await
                    .map_or(0, |head| head.size),
            };
            let written = storage::Written { bytes, version_id };
            file_service::record_version(state, &created, &written).await;
            Ok(Restored {
                stored: Stored {
                    file: created,
                    bytes: written.bytes,
                    key: version.key,
                },
                replaced: live.map(|old| old.id),
            })
        }
        Err(error) => {
            let unstored = match &live {
                Some(old) => UnstoredWrite::Replaced {
                    old_id: old.id,
                    new_id,
                },
                None => UnstoredWrite::Created { id: new_id },
            };
            file_service::undo_unstored_write(&state.db, unstored, &version.key).await;
            Err(write(UploadError::Storage(error.to_string())))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{expiry, is_past};
    use chrono::{TimeZone, Utc};

    #[test]
    fn content_expires_the_retention_days_after_it_was_superseded() {
        let superseded = Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap();
        assert_eq!(
            expiry(superseded, 30),
            Some(Utc.with_ymd_and_hms(2026, 1, 31, 12, 0, 0).unwrap())
        );
        let day = |n| superseded + chrono::Duration::days(n);
        assert!(!is_past(expiry(superseded, 30), day(29)));
        assert!(is_past(expiry(superseded, 30), day(30)));
        assert!(!is_past(expiry(superseded, 0), day(10_000)));
        assert_eq!(expiry(superseded, 0), None, "0 keeps old versions forever");
        assert_eq!(expiry(superseded, u32::MAX), None, "too far off to name");
    }
}
