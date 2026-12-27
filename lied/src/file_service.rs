//! Shared file upload/replace orchestration, called by **both** the `/v1` REST
//! tree ([`crate::routes::files`]) and the `/admin` console
//! ([`crate::routes::admin::files`]). Keeping the create-then-stream, key
//! derivation, provenance, format rules, and rollback in one place stops the
//! two surfaces (and a future MCP tool) from diverging — docs/design.md: business
//! logic lives in the domain/service layer, not duplicated in HTTP handlers.
//!
//! Each caller maps [`UploadError`] to its own response style (RFC 7807 for
//! `/v1`, HTML for the console).

use uuid::Uuid;

use crate::domain::file;
use crate::state::AppState;
use crate::storage::{self, ChunkSource};

/// A stored file: the row, the byte count that reached object storage, and the
/// derived object key. The key is returned (not just used internally) so every
/// caller can record it in the audit payload — when the DB and MinIO disagree,
/// "which object did this write touch" is the field that resolves it.
#[derive(Debug)]
pub struct Stored {
    pub file: file::File,
    pub bytes: u64,
    pub key: String,
}

/// Why a store operation failed, independent of the HTTP surface.
#[derive(thiserror::Error, Debug)]
pub enum UploadError {
    #[error("mime type '{0}' is not a stored format")]
    UnsupportedMime(String),
    /// The *stored* file's `mime_type` is not in the lookup table — a
    /// corrupt-row bug on our side, not a bad request. Kept distinct from
    /// [`UploadError::UnsupportedMime`] so it surfaces as a 500 rather than
    /// blaming the client for a media type they never sent.
    #[error("stored file has an unrecognized mime type '{0}'")]
    StoredMimeUnknown(String),
    #[error("the file needs a name")]
    EmptyName,
    #[error("a replacement must keep the original's format ({expected})")]
    FormatMismatch { expected: String },
    #[error("a file with this name and format already exists here")]
    Duplicate,
    #[error("the arrangement or voice no longer exists")]
    NotFound,
    #[error("the file being replaced no longer exists")]
    ReplaceTargetGone,
    #[error("upload exceeds the maximum allowed size of {limit} bytes")]
    TooLarge { limit: u64 },
    /// `LIED_MAX_FILES_PER_VOICE` reached (#45).
    #[error("this voice already holds the maximum of {limit} files")]
    TooManyFiles { limit: u32 },
    #[error("database error")]
    Db(#[from] sqlx::Error),
    #[error("storage error: {0}")]
    Storage(String),
}

pub(crate) fn map_file_error(err: file::FileError) -> UploadError {
    match err {
        file::FileError::Duplicate => UploadError::Duplicate,
        file::FileError::ReplaceTargetGone | file::FileError::Superseded => {
            UploadError::ReplaceTargetGone
        }
        file::FileError::UnsupportedMime => UploadError::StoredMimeUnknown("unknown".to_string()),
        file::FileError::TooManyFiles { limit } => UploadError::TooManyFiles { limit },
        file::FileError::Database(e) => UploadError::Db(e),
    }
}

fn map_storage_error(err: storage::StorageError) -> UploadError {
    match err {
        storage::StorageError::TooLarge { limit } => UploadError::TooLarge { limit },
        other => UploadError::Storage(other.to_string()),
    }
}

/// What a write did to the `File` rows before its bytes were stored: what
/// [`undo_unstored_write`] has to take back when they never land.
#[derive(Debug, Clone, Copy)]
pub enum UnstoredWrite {
    /// A new row was inserted.
    Created { id: Uuid },
    /// `old_id` was swapped out for the new row `new_id`.
    Replaced { old_id: Uuid, new_id: Uuid },
}

/// Take back a row write whose bytes never reached object storage. Shared by
/// every upload path (`/v1`, the console, WebDAV) so they cannot drift (#109).
///
/// - A new row is **hard-deleted**: it references an object that was never
///   written, so it must not be listable or restorable as a removed file.
/// - A replace is undone: the new row goes, the old one is live again (its
///   object was never overwritten, because the new bytes never landed).
///
/// A failed rollback is logged at `error` with the ids and the key, never
/// swallowed: it leaves exactly the state an operator must be able to find.
pub async fn undo_unstored_write(db: &sqlx::PgPool, write: UnstoredWrite, key: &str) {
    match write {
        UnstoredWrite::Created { id } => {
            if let Err(rollback_error) = file::hard_delete(db, id).await {
                tracing::error!(
                    %rollback_error,
                    file_id = %id,
                    key = %key,
                    "failed to roll back the row for an upload that never stored its bytes"
                );
            }
        }
        UnstoredWrite::Replaced { old_id, new_id } => {
            if let Err(rollback_error) = file::restore_replaced(db, old_id, new_id).await {
                tracing::error!(
                    %rollback_error,
                    old_file_id = %old_id,
                    new_file_id = %new_id,
                    key = %key,
                    "failed to undo a replace whose bytes never stored; the old file is left soft-deleted"
                );
            }
        }
    }
}

/// The key a file's object is stored under; `None` if its arrangement or voice
/// no longer exists.
async fn key_of(state: &AppState, f: &file::File) -> Result<Option<String>, sqlx::Error> {
    let slugs = file::resolve_path_slugs(&state.db, f.arrangement_id, f.voice_id).await?;
    Ok(slugs
        .zip(file::format_and_ext_for_mime(&f.mime_type))
        .map(|(slugs, (_, ext))| {
            file::derived_key(
                &slugs.org_slug,
                &slugs.arrangement_slug,
                slugs.voice_slug.as_deref(),
                &f.name,
                ext,
            )
        }))
}

/// Finish a write whose bytes are stored: record the object version on its
/// `File` row, so this content stays reachable once it is replaced (#117),
/// then see to it that the live file's content is the one on top
/// ([`settle`]). Shared by every write path.
///
/// Best effort: the bytes are stored and the file is good, so a failure is
/// logged and does not fail the upload. [`keep_version_of`] gets another
/// chance at the version before the file is overwritten.
pub async fn record_version(state: &AppState, stored: &file::File, written: &storage::Written) {
    let Some(version_id) = &written.version_id else {
        return; // a bucket without versioning keeps no history
    };
    if let Err(error) = file::set_storage_version(&state.db, stored.id, version_id).await {
        tracing::error!(%error, file_id = %stored.id, version_id, "failed to record the object version of a stored file");
        return;
    }
    if let Err(error) = settle(state, stored).await {
        tracing::error!(%error, file_id = %stored.id, "could not check that the live file's content is the one on top");
    }
}

/// Two writes to one file can overlap: a slow upload's row is live while its
/// bytes still stream, so a restore can swap that row out and store its own
/// content, which the upload then buries. The rows decide who is live, so
/// whoever records last finds the mismatch and puts the live file's version
/// back on top. A live file with no version recorded yet is still being
/// written, and does this itself when it is done.
async fn settle(state: &AppState, stored: &file::File) -> Result<(), String> {
    /// Keeps two writers from repairing the same file twice. Per process is
    /// enough: a second repair copies the same content again.
    static REPAIR: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    let Some(buried) = buried_live_file(state, stored).await? else {
        return Ok(());
    };
    let _guard = REPAIR.lock().await;
    let Some((live, key, version_id)) = buried_live_file(state, &buried.0).await? else {
        return Ok(());
    };
    let restored = storage::restore_version(
        &state.s3,
        &state.config.s3_bucket,
        &key,
        &version_id,
        &live.mime_type,
    )
    .await
    .map_err(|e| e.to_string())?;
    if let Some(restored) = restored {
        file::set_storage_version(&state.db, live.id, &restored)
            .await
            .map_err(|e| e.to_string())?;
    }
    tracing::info!(file_id = %live.id, key, "put a live file's content back on top after overlapping writes");
    Ok(())
}

/// The live file at `f`'s key with its key and recorded version, if the store
/// holds that version but has another one on top.
async fn buried_live_file(
    state: &AppState,
    f: &file::File,
) -> Result<Option<(file::File, String, String)>, String> {
    let live = file::find_by_location(&state.db, f.arrangement_id, f.voice_id, &f.name, f.format)
        .await
        .map_err(|e| e.to_string())?;
    let Some(live) = live else { return Ok(None) };
    let recorded = file::storage_version(&state.db, live.id)
        .await
        .map_err(|e| e.to_string())?;
    let key = key_of(state, &live).await.map_err(|e| e.to_string())?;
    let (Some(recorded), Some(key)) = (recorded, key) else {
        return Ok(None);
    };
    let (s3, bucket) = (&state.s3, &state.config.s3_bucket);
    let top = storage::top_version(s3, bucket, &key)
        .await
        .map_err(|e| e.to_string())?;
    if top.as_ref() == Some(&recorded) || !storage::has_version(s3, bucket, &key, &recorded).await {
        return Ok(None);
    }
    Ok(Some((live, key, recorded)))
}

/// How long [`keep_version_of`] may take. It only secures the history, so a
/// slow or unreachable store must not hold up a delete, which needs no store.
const KEEP_VERSION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Soft-delete a file, for every surface. Its version is made sure of first
/// ([`keep_version_of`]): the next upload of that name overwrites the object.
/// Returns whether a live row was hidden.
pub async fn delete(state: &AppState, target: &file::File) -> Result<bool, sqlx::Error> {
    keep_version_of(state, target).await;
    file::soft_delete(&state.db, target.id).await
}

/// Before a write under this name and type: make sure of the versions of what
/// it supersedes ([`keep_version_of`]). That is the live file of the slot
/// (an image of another type has its own key) and the last file stored at the
/// very key the write covers, which may have been deleted long ago.
pub async fn keep_versions_before(
    state: &AppState,
    live: Option<&file::File>,
    new: &file::NewFile<'_>,
) {
    if let Some(live) = live {
        keep_version_of(state, live).await;
    }
    match file::find_last_stored(
        &state.db,
        new.arrangement_id,
        new.voice_id,
        new.name,
        new.mime_type,
    )
    .await
    {
        Ok(Some(last)) if live.is_none_or(|live| live.id != last.id) => {
            keep_version_of(state, &last).await;
        }
        Ok(_) => {}
        Err(error) => {
            tracing::warn!(%error, name = new.name, "could not look up the file a write covers");
        }
    }
}

/// While the object at `old`'s key is still its own, make sure the row says
/// which version holds its content. It may not: the file predates #117, or the
/// bucket was rebuilt from a backup, which gives every object a new version.
/// Without this the first replacement of every such file would be the one that
/// cannot be undone.
///
/// Best effort, like [`record_version`].
async fn keep_version_of(state: &AppState, old: &file::File) {
    let work = async {
        let Some(key) = key_of(state, old).await.map_err(|e| e.to_string())? else {
            return Ok(());
        };
        let known = file::storage_version(&state.db, old.id)
            .await
            .map_err(|e| e.to_string())?;
        let (s3, bucket) = (&state.s3, &state.config.s3_bucket);
        if let Some(known) = &known {
            if storage::has_version(s3, bucket, &key, known).await {
                return Ok(());
            }
        }
        let top = match storage::top_version(s3, bucket, &key).await {
            Err(storage::StorageError::NotFound) => return Ok(()),
            other => other.map_err(|e| e.to_string())?,
        };
        if let Some(version_id) = top {
            file::adopt_storage_version(&state.db, old.id, known.as_deref(), &version_id)
                .await
                .map_err(|e| e.to_string())?;
        }
        Ok::<(), String>(())
    };
    let result = tokio::time::timeout(KEEP_VERSION_TIMEOUT, work)
        .await
        .unwrap_or_else(|_| Err("the object store did not answer in time".to_string()));
    if let Err(error) = result {
        tracing::warn!(%error, file_id = %old.id, "could not record the version of a file about to be replaced or deleted");
    }
}

/// Store an uploaded file: validate the mime/name, insert the row (cheap
/// duplicate detection), then stream the bytes to MinIO. On a streaming
/// failure the never-written row is **hard-deleted** so no phantom remains.
pub async fn store_upload(
    state: &AppState,
    arrangement_id: Uuid,
    voice_id: Option<Uuid>,
    file_name: &str,
    mime: &str,
    created_by: Option<Uuid>,
    chunk: impl ChunkSource,
) -> Result<Stored, UploadError> {
    let (format, ext) = file::format_and_ext_for_mime(mime)
        .ok_or_else(|| UploadError::UnsupportedMime(mime.to_string()))?;
    let name = file::name_stem(file_name).ok_or(UploadError::EmptyName)?;
    let slugs = file::resolve_path_slugs(&state.db, arrangement_id, voice_id)
        .await?
        .ok_or(UploadError::NotFound)?;
    let key = file::derived_key(
        &slugs.org_slug,
        &slugs.arrangement_slug,
        slugs.voice_slug.as_deref(),
        &name,
        ext,
    );

    let id = Uuid::now_v7();
    let new = file::NewFile {
        arrangement_id,
        voice_id,
        name: &name,
        format,
        mime_type: mime,
        derived_from_file_id: None,
        conversion_quality: None,
        created_by,
    };
    keep_versions_before(state, None, &new).await;
    let created = file::create(&state.db, id, new, state.config.max_files_per_voice)
        .await
        .map_err(map_file_error)?;

    match storage::upload_streaming(
        &state.s3,
        &state.config.s3_bucket,
        &key,
        mime,
        state.config.max_upload_bytes,
        chunk,
    )
    .await
    {
        Ok(written) => {
            record_version(state, &created, &written).await;
            Ok(Stored {
                file: created,
                bytes: written.bytes,
                key,
            })
        }
        Err(error) => {
            undo_unstored_write(&state.db, UnstoredWrite::Created { id }, &key).await;
            Err(map_storage_error(error))
        }
    }
}

/// Replace an existing file with new bytes. A replacement is an **identity
/// swap**: it must keep the original's format *and* extension (so the derived
/// key and the stored object are the same — the object is overwritten, never
/// orphaned), and it carries the original's mime, provenance
/// (`derived_from_file_id`), and `conversion_quality` onto the new row. On a
/// streaming failure the row swap is undone, leaving the original live.
pub async fn store_replacement(
    state: &AppState,
    old: &file::File,
    mime: &str,
    created_by: Option<Uuid>,
    chunk: impl ChunkSource,
) -> Result<Stored, UploadError> {
    // An unrecognized mime on the STORED row is our data bug (it passed this
    // same table on write), not a client error — see `StoredMimeUnknown`.
    let (old_format, old_ext) = file::format_and_ext_for_mime(&old.mime_type)
        .ok_or_else(|| UploadError::StoredMimeUnknown(old.mime_type.clone()))?;
    let new_pair = file::format_and_ext_for_mime(mime)
        .ok_or_else(|| UploadError::UnsupportedMime(mime.to_string()))?;
    if new_pair != (old_format, old_ext) {
        return Err(UploadError::FormatMismatch {
            expected: format!("{old_format} (.{old_ext})"),
        });
    }

    let slugs = file::resolve_path_slugs(&state.db, old.arrangement_id, old.voice_id)
        .await?
        .ok_or(UploadError::NotFound)?;
    // Old name + old ext → the SAME key the original occupies.
    let key = file::derived_key(
        &slugs.org_slug,
        &slugs.arrangement_slug,
        slugs.voice_slug.as_deref(),
        &old.name,
        old_ext,
    );

    keep_version_of(state, old).await;
    let new_id = Uuid::now_v7();
    let created = file::replace(
        &state.db,
        old.id,
        new_id,
        file::NewFile {
            arrangement_id: old.arrangement_id,
            voice_id: old.voice_id,
            name: &old.name,
            format: old_format,
            mime_type: &old.mime_type,
            derived_from_file_id: old.derived_from_file_id,
            conversion_quality: old.conversion_quality,
            created_by,
        },
    )
    .await
    .map_err(map_file_error)?;

    match storage::upload_streaming(
        &state.s3,
        &state.config.s3_bucket,
        &key,
        &old.mime_type,
        state.config.max_upload_bytes,
        chunk,
    )
    .await
    {
        Ok(written) => {
            record_version(state, &created, &written).await;
            Ok(Stored {
                file: created,
                bytes: written.bytes,
                key,
            })
        }
        Err(error) => {
            undo_unstored_write(
                &state.db,
                UnstoredWrite::Replaced {
                    old_id: old.id,
                    new_id,
                },
                &key,
            )
            .await;
            Err(map_storage_error(error))
        }
    }
}
