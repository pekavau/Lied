//! File: a stored representation of a voice or full score in a specific
//! format (docs/design.md Entities: File). Issue #7 adds upload/download with the
//! content streamed to/from MinIO; this module owns the DB rows and the
//! derived-storage-key computation. The actual byte streaming lives in
//! [`crate::storage`].
//!
//! **Derived storage key.** The MinIO object key is NOT stored — it is
//! computed from the entity tree (docs/design.md Decisions: storage path), so the
//! REST view and the WebDAV view always agree:
//!   - voice file:      `orgs/<org>/arrangements/<arr>/voices/<voice>/<name>.<ext>`
//!   - full-score file: `orgs/<org>/arrangements/<arr>/score/<name>.<ext>`
//!
//! **Atomic replacement.** Replacing a file is never an in-place mutation:
//! [`replace`] inserts a new row and soft-deletes the old one in one
//! transaction, preserving the `derived_from_file_id` chain and audit history
//! (docs/design.md Decisions: atomic file replacement).

use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::PgPool;
use utoipa::ToSchema;
use uuid::Uuid;

text_enum! {
    /// `File.format`: the coarse routing key, derived from the MIME type.
    pub enum FileFormat {
        LilyPond = "lilypond",
        MusicXml = "musicxml",
        Pdf = "pdf",
        Image = "image",
    }
}

text_enum! {
    /// `File.conversion_quality`: how a derived file came about; none for an
    /// uploaded source.
    pub enum ConversionQuality {
        Clean = "clean",
        Omr = "omr",
        Manual = "manual",
    }
}

/// Wire representation of a `file` row. `camelCase` per docs/design.md's JSON
/// convention. The MinIO key is derived, not a column — see [`derived_key`].
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct File {
    pub id: Uuid,
    pub arrangement_id: Uuid,
    /// `None` for a full-score file.
    pub voice_id: Option<Uuid>,
    /// Filename without extension.
    pub name: String,
    pub format: FileFormat,
    pub mime_type: String,
    pub derived_from_file_id: Option<Uuid>,
    pub conversion_quality: Option<ConversionQuality>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub created_by: Option<Uuid>,
    pub deleted_at: Option<DateTime<Utc>>,
}

#[derive(thiserror::Error, Debug)]
pub enum FileError {
    #[error("database error")]
    Database(#[from] sqlx::Error),
    #[error("a file with this name and format already exists here")]
    Duplicate,
    #[error("unsupported or unrecognized mime type")]
    UnsupportedMime,
    /// The file targeted by a replace was concurrently soft-deleted between
    /// the caller's lookup and the replace transaction.
    #[error("the file being replaced no longer exists")]
    ReplaceTargetGone,
    /// Restoring this file would serve the wrong bytes: a newer file has since
    /// occupied the same derived storage key, so the object there is not this
    /// file's content (see [`undelete`]).
    #[error("a newer file has taken this file's storage slot")]
    Superseded,
    /// The voice (or, for a full-score file, the arrangement's score) already
    /// holds `limit` live files: `LIED_MAX_FILES_PER_VOICE` (#45).
    #[error("this voice already holds the maximum of {limit} files")]
    TooManyFiles { limit: u32 },
}

/// Map a MIME type to the coarse `format` routing key and the canonical file
/// extension used in the derived MinIO key (docs/design.md: `format` is derived
/// from `mime_type` via a lookup table; the invariant is they must agree).
/// Returns `None` for an unrecognized type so the caller can 415/400.
pub fn format_and_ext_for_mime(mime: &str) -> Option<(FileFormat, &'static str)> {
    // Normalize: drop any `; charset=…` parameter and lowercase.
    let base = mime.split(';').next().unwrap_or(mime).trim();
    let base = base.to_ascii_lowercase();
    let pair = match base.as_str() {
        "application/x-lilypond" | "text/x-lilypond" => (FileFormat::LilyPond, "ly"),
        "application/vnd.recordare.musicxml+xml" | "application/vnd.recordare.musicxml" => {
            (FileFormat::MusicXml, "musicxml")
        }
        "application/pdf" => (FileFormat::Pdf, "pdf"),
        "image/png" => (FileFormat::Image, "png"),
        "image/jpeg" => (FileFormat::Image, "jpg"),
        "image/tiff" => (FileFormat::Image, "tif"),
        "image/gif" => (FileFormat::Image, "gif"),
        "image/webp" => (FileFormat::Image, "webp"),
        "image/bmp" => (FileFormat::Image, "bmp"),
        _ => return None,
    };
    Some(pair)
}

/// Map a lowercase file extension to its canonical MIME type — the reverse of
/// [`format_and_ext_for_mime`], used on WebDAV `PUT` where the client provides
/// a filename (with extension) but rarely a reliable `Content-Type`. Returns
/// `None` for an unsupported extension (caller maps to a WebDAV `403`).
pub fn mime_for_ext(ext: &str) -> Option<&'static str> {
    let e = ext.to_ascii_lowercase();
    let mime = match e.as_str() {
        "ly" => "application/x-lilypond",
        "musicxml" => "application/vnd.recordare.musicxml+xml",
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "tif" | "tiff" => "image/tiff",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        _ => return None,
    };
    Some(mime)
}

/// Split a WebDAV filename into `(stem, extension)` on the last `.`. Returns
/// `None` if there is no extension (a File row always has a format/extension).
pub fn split_filename(filename: &str) -> Option<(&str, &str)> {
    let (stem, ext) = filename.rsplit_once('.')?;
    if stem.is_empty() || ext.is_empty() {
        return None;
    }
    Some((stem, ext))
}

/// The stored `File.name` for an **uploaded** file: the base name with any
/// client-supplied directory components stripped (browsers may send a path in
/// `filename`), the extension removed, and surrounding whitespace trimmed.
/// `None` for an empty result. Used by upload/replace so a hostile filename
/// like `../../x.pdf` can't inject path segments into the derived storage key.
pub fn name_stem(file_name: &str) -> Option<String> {
    let base = file_name.rsplit(['/', '\\']).next().unwrap_or(file_name);
    let stem = base.rsplit_once('.').map(|(s, _)| s).unwrap_or(base).trim();
    if stem.is_empty() {
        None
    } else {
        Some(stem.to_string())
    }
}

/// Build the WebDAV filename (`<name>.<ext>`) for a stored file, deriving the
/// extension from its `mime_type`. Returns `None` if the mime is unrecognized
/// (which would be a stored-data bug, since it passed the same table on write).
pub fn webdav_filename(name: &str, mime_type: &str) -> Option<String> {
    let (_format, ext) = format_and_ext_for_mime(mime_type)?;
    Some(format!("{name}.{ext}"))
}

/// Compute the derived MinIO object key from the entity-tree slugs. `voice`
/// is `Some` for a voice file, `None` for a full-score file.
pub fn derived_key(
    org_slug: &str,
    arrangement_slug: &str,
    voice_slug: Option<&str>,
    name: &str,
    ext: &str,
) -> String {
    match voice_slug {
        Some(voice) => {
            format!("orgs/{org_slug}/arrangements/{arrangement_slug}/voices/{voice}/{name}.{ext}")
        }
        None => {
            format!("orgs/{org_slug}/arrangements/{arrangement_slug}/score/{name}.{ext}")
        }
    }
}

/// The slugs needed to build a derived key for a file under
/// `(arrangement_id, voice_id)`. `voice_slug` is `None` for full-score files.
pub struct PathSlugs {
    pub org_slug: String,
    pub arrangement_slug: String,
    pub voice_slug: Option<String>,
}

/// Resolve the org / arrangement / (optional) voice slugs for a file's
/// location. Returns `None` if the arrangement (or the named voice) does not
/// exist as a live row. Validates that `voice_id`, when given, belongs to
/// `arrangement_id`.
pub async fn resolve_path_slugs(
    pool: &PgPool,
    arrangement_id: Uuid,
    voice_id: Option<Uuid>,
) -> Result<Option<PathSlugs>, sqlx::Error> {
    // Always need the org + arrangement slug.
    let arr = sqlx::query!(
        r#"
        SELECT o.slug AS org_slug, a.slug AS arrangement_slug
        FROM arrangement a
        JOIN organization o ON o.id = a.organization_id
        WHERE a.id = $1 AND a.deleted_at IS NULL
        "#,
        arrangement_id,
    )
    .fetch_optional(pool)
    .await?;

    let Some(arr) = arr else {
        return Ok(None);
    };

    let voice_slug = match voice_id {
        Some(vid) => {
            let v = sqlx::query!(
                r#"SELECT slug FROM voice WHERE id = $1 AND arrangement_id = $2 AND deleted_at IS NULL"#,
                vid,
                arrangement_id,
            )
            .fetch_optional(pool)
            .await?;
            match v {
                Some(v) => Some(v.slug),
                // Named voice doesn't belong to this arrangement (or is gone).
                None => return Ok(None),
            }
        }
        None => None,
    };

    Ok(Some(PathSlugs {
        org_slug: arr.org_slug,
        arrangement_slug: arr.arrangement_slug,
        voice_slug,
    }))
}

/// Fields for inserting a new file row. The MinIO object is uploaded
/// separately (see [`crate::storage`]); this only records the DB identity.
pub struct NewFile<'a> {
    pub arrangement_id: Uuid,
    pub voice_id: Option<Uuid>,
    pub name: &'a str,
    pub format: FileFormat,
    pub mime_type: &'a str,
    pub derived_from_file_id: Option<Uuid>,
    pub conversion_quality: Option<ConversionQuality>,
    pub created_by: Option<Uuid>,
}

fn map_write_error(err: sqlx::Error) -> FileError {
    if let sqlx::Error::Database(ref db_err) = err {
        if let Some(c) = db_err.constraint() {
            if c == "file_voice_file_key" || c == "file_score_file_key" {
                return FileError::Duplicate;
            }
        }
    }
    FileError::Database(err)
}

/// Lock the bucket a file lives in (its voice, or for a full-score file,
/// `voice_id = None`, its arrangement) and count the bucket's live files.
///
/// The lock makes "count, then add one" a single step per bucket, so two
/// concurrent uploads cannot both pass the check at `limit - 1`. It is
/// `FOR NO KEY UPDATE`, which the file insert's foreign-key check
/// (`KEY SHARE`) does not conflict with. Soft-deleted rows do not count:
/// every replace leaves one behind, and a much-revised voice must not run
/// out of room.
async fn lock_bucket_and_count_live(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    arrangement_id: Uuid,
    voice_id: Option<Uuid>,
) -> Result<i64, sqlx::Error> {
    match voice_id {
        Some(voice_id) => {
            sqlx::query_scalar!(
                r#"SELECT id FROM voice WHERE id = $1 FOR NO KEY UPDATE"#,
                voice_id
            )
            .fetch_optional(&mut **tx)
            .await?;
        }
        None => {
            sqlx::query_scalar!(
                r#"SELECT id FROM arrangement WHERE id = $1 FOR NO KEY UPDATE"#,
                arrangement_id
            )
            .fetch_optional(&mut **tx)
            .await?;
        }
    }
    sqlx::query_scalar!(
        r#"
        SELECT count(*) AS "count!" FROM file
        WHERE arrangement_id = $1 AND voice_id IS NOT DISTINCT FROM $2
          AND deleted_at IS NULL
        "#,
        arrangement_id,
        voice_id,
    )
    .fetch_one(&mut **tx)
    .await
}

/// Whether a voice (or, with `voice_id = None`, an arrangement's full score)
/// has room for one more live file under `max_files`. An early, unlocked
/// answer for a client that should be refused before it sends a body (a
/// WebDAV PUT, #26); [`create`] makes the authoritative check under the lock.
pub async fn has_room(
    pool: &PgPool,
    arrangement_id: Uuid,
    voice_id: Option<Uuid>,
    max_files: u32,
) -> Result<bool, sqlx::Error> {
    let live = sqlx::query_scalar!(
        r#"
        SELECT count(*) AS "count!" FROM file
        WHERE arrangement_id = $1 AND voice_id IS NOT DISTINCT FROM $2
          AND deleted_at IS NULL
        "#,
        arrangement_id,
        voice_id,
    )
    .fetch_one(pool)
    .await?;
    Ok(live < i64::from(max_files))
}

/// Refuse a write that would take a bucket past `max_files` live files.
async fn check_room(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    arrangement_id: Uuid,
    voice_id: Option<Uuid>,
    max_files: u32,
) -> Result<(), FileError> {
    let live = lock_bucket_and_count_live(tx, arrangement_id, voice_id).await?;
    if live >= i64::from(max_files) {
        return Err(FileError::TooManyFiles { limit: max_files });
    }
    Ok(())
}

/// Insert a file row. Maps the unique-index violation (live duplicate
/// `(arrangement, voice, name, format)`) to [`FileError::Duplicate`].
///
/// `max_files` is `LIED_MAX_FILES_PER_VOICE`: a voice that already holds
/// that many live files refuses a new one with [`FileError::TooManyFiles`].
/// An arrangement's full score is capped the same way. A [`replace`] is
/// exempt, because it swaps one live file for another.
pub async fn create(
    pool: &PgPool,
    id: Uuid,
    new: NewFile<'_>,
    max_files: u32,
) -> Result<File, FileError> {
    let mut tx = pool.begin().await?;
    check_room(&mut tx, new.arrangement_id, new.voice_id, max_files).await?;
    let row = sqlx::query_as!(
        File,
        r#"
        INSERT INTO file (
            id, arrangement_id, voice_id, name, format, mime_type,
            derived_from_file_id, conversion_quality, created_by
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
        RETURNING
            id, arrangement_id, voice_id, name, format as "format: FileFormat", mime_type,
            derived_from_file_id, conversion_quality as "conversion_quality: ConversionQuality",
            created_at as "created_at: DateTime<Utc>",
            updated_at as "updated_at: DateTime<Utc>",
            created_by,
            deleted_at as "deleted_at: DateTime<Utc>"
        "#,
        id,
        new.arrangement_id,
        new.voice_id,
        new.name,
        new.format.as_str(),
        new.mime_type,
        new.derived_from_file_id,
        new.conversion_quality.map(|q| q.as_str()),
        new.created_by,
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(map_write_error)?;
    tx.commit().await?;

    Ok(row)
}

/// Find a live file by its logical location `(arrangement, voice, name,
/// format)` — the natural key WebDAV addresses a file by (score files have
/// `voice_id = None`). Returns `None` if absent or soft-deleted.
pub async fn find_by_location(
    pool: &PgPool,
    arrangement_id: Uuid,
    voice_id: Option<Uuid>,
    name: &str,
    format: FileFormat,
) -> Result<Option<File>, sqlx::Error> {
    sqlx::query_as!(
        File,
        r#"
        SELECT
            id, arrangement_id, voice_id, name, format as "format: FileFormat", mime_type,
            derived_from_file_id, conversion_quality as "conversion_quality: ConversionQuality",
            created_at as "created_at: DateTime<Utc>",
            updated_at as "updated_at: DateTime<Utc>",
            created_by,
            deleted_at as "deleted_at: DateTime<Utc>"
        FROM file
        WHERE arrangement_id = $1
          AND ($2::uuid IS NULL AND voice_id IS NULL OR voice_id = $2)
          AND name = $3 AND format = $4
          AND deleted_at IS NULL
        "#,
        arrangement_id,
        voice_id,
        name,
        format.as_str(),
    )
    .fetch_optional(pool)
    .await
}

/// Look up a live file by id.
pub async fn find_by_id(pool: &PgPool, id: Uuid) -> Result<Option<File>, sqlx::Error> {
    sqlx::query_as!(
        File,
        r#"
        SELECT
            id, arrangement_id, voice_id, name, format as "format: FileFormat", mime_type,
            derived_from_file_id, conversion_quality as "conversion_quality: ConversionQuality",
            created_at as "created_at: DateTime<Utc>",
            updated_at as "updated_at: DateTime<Utc>",
            created_by,
            deleted_at as "deleted_at: DateTime<Utc>"
        FROM file
        WHERE id = $1 AND deleted_at IS NULL
        "#,
        id,
    )
    .fetch_optional(pool)
    .await
}

/// Look up a file by id including soft-deleted rows (audit / undelete flows).
pub async fn find_by_id_including_deleted(
    pool: &PgPool,
    id: Uuid,
) -> Result<Option<File>, sqlx::Error> {
    sqlx::query_as!(
        File,
        r#"
        SELECT
            id, arrangement_id, voice_id, name, format as "format: FileFormat", mime_type,
            derived_from_file_id, conversion_quality as "conversion_quality: ConversionQuality",
            created_at as "created_at: DateTime<Utc>",
            updated_at as "updated_at: DateTime<Utc>",
            created_by,
            deleted_at as "deleted_at: DateTime<Utc>"
        FROM file
        WHERE id = $1
        "#,
        id,
    )
    .fetch_optional(pool)
    .await
}

/// Sort allowlist for the file lists (`GET …/files`, #126): wire name → SQL
/// column. `name` is the filename without its extension.
pub const SORT_ALLOWLIST: &[(&str, &str)] = &[("createdAt", "f.created_at"), ("name", "f.name")];

/// The sort a file list uses when the request names none: newest first. The
/// OpenAPI description must name it; `sort_and_filter_docs_match_the_allowlists`
/// checks that it does.
pub const DEFAULT_SORT: (&str, crate::listing::SortDirection) =
    ("f.created_at", crate::listing::SortDirection::Desc);

/// Filter allowlist: `format` is a [`FileFormat`].
pub const FILTER_ALLOWLIST: &[&str] = &["format"];

/// [`list_sorted`] newest first, unfiltered.
pub async fn list(
    pool: &PgPool,
    arrangement_id: Uuid,
    voice_id: Option<Uuid>,
    limit: i64,
    offset: i64,
) -> Result<(Vec<File>, i64), sqlx::Error> {
    let (column, direction) = DEFAULT_SORT;
    list_sorted(
        pool,
        arrangement_id,
        voice_id,
        limit,
        offset,
        column,
        direction,
        None,
    )
    .await
}

/// One page of the live files under an arrangement, plus the total:
/// `voice_id = Some(v)` lists that voice's files, `None` the full-score files
/// (`voice_id IS NULL`). Applies the hide-with-references filter on the
/// parent arrangement. `sort_column` must come from [`SORT_ALLOWLIST`] (via
/// `listing::resolve_sort`); `id` breaks ties so offset pagination is
/// stable. `format`, if given, keeps that one format.
///
/// [`list`] is this in the default order, unfiltered (the console, WebDAV).
#[allow(clippy::too_many_arguments)]
pub async fn list_sorted(
    pool: &PgPool,
    arrangement_id: Uuid,
    voice_id: Option<Uuid>,
    limit: i64,
    offset: i64,
    sort_column: &str,
    sort_direction: crate::listing::SortDirection,
    format: Option<FileFormat>,
) -> Result<(Vec<File>, i64), sqlx::Error> {
    use sqlx::Row as _;
    let direction = sort_direction.as_sql();
    const WHERE: &str = "f.arrangement_id = $1
          AND f.deleted_at IS NULL
          AND a.deleted_at IS NULL
          AND ($2::uuid IS NULL AND f.voice_id IS NULL OR f.voice_id = $2)
          AND ($3::text IS NULL OR f.format = $3)";
    // Runtime `sqlx::query`: the ORDER BY column is chosen at runtime, from
    // the allowlist only (never from input), as in `voice::list_for_arrangement`.
    let query = format!(
        r#"
        SELECT
            f.id, f.arrangement_id, f.voice_id, f.name, f.format, f.mime_type,
            f.derived_from_file_id, f.conversion_quality,
            f.created_at, f.updated_at, f.created_by, f.deleted_at,
            count(*) OVER() AS total
        FROM file f
        JOIN arrangement a ON a.id = f.arrangement_id
        WHERE {WHERE}
        ORDER BY {sort_column} {direction}, f.id ASC
        LIMIT $4 OFFSET $5
        "#
    );
    let rows = sqlx::query(&query)
        .bind(arrangement_id)
        .bind(voice_id)
        .bind(format.map(|f| f.as_str()))
        .bind(limit)
        .bind(offset)
        .fetch_all(pool)
        .await?;

    let total = match rows.first() {
        Some(row) => row.try_get::<i64, _>("total")?,
        // An offset past the end returns no window count: count directly.
        None => {
            let count = format!(
                "SELECT count(*) FROM file f JOIN arrangement a ON a.id = f.arrangement_id
                 WHERE {WHERE}"
            );
            sqlx::query_scalar::<_, i64>(&count)
                .bind(arrangement_id)
                .bind(voice_id)
                .bind(format.map(|f| f.as_str()))
                .fetch_one(pool)
                .await?
        }
    };

    let files = rows
        .into_iter()
        .map(|row| {
            Ok(File {
                id: row.try_get("id")?,
                arrangement_id: row.try_get("arrangement_id")?,
                voice_id: row.try_get("voice_id")?,
                name: row.try_get("name")?,
                format: row.try_get("format")?,
                mime_type: row.try_get("mime_type")?,
                derived_from_file_id: row.try_get("derived_from_file_id")?,
                conversion_quality: row.try_get("conversion_quality")?,
                created_at: row.try_get("created_at")?,
                updated_at: row.try_get("updated_at")?,
                created_by: row.try_get("created_by")?,
                deleted_at: row.try_get("deleted_at")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;

    Ok((files, total))
}

/// The soft-deleted files for an arrangement (or one of its voices when
/// `voice_id` is `Some`), most-recently-deleted first, plus the total count.
/// Powers the console's "previous / deleted versions" list — a replaced file
/// leaves its old row soft-deleted here, and each is restorable. The parent
/// arrangement must be live (a soft-deleted arrangement hides its whole
/// subtree).
///
/// Paginated because this set only ever grows: every replace of a file adds a
/// row, so an unbounded query would degrade with the file's edit history.
pub async fn list_deleted(
    pool: &PgPool,
    arrangement_id: Uuid,
    voice_id: Option<Uuid>,
    limit: i64,
    offset: i64,
) -> Result<(Vec<File>, i64), sqlx::Error> {
    let rows = sqlx::query_as!(
        File,
        r#"
        SELECT
            f.id, f.arrangement_id, f.voice_id, f.name, f.format as "format: FileFormat", f.mime_type,
            f.derived_from_file_id, f.conversion_quality as "conversion_quality: ConversionQuality",
            f.created_at as "created_at: DateTime<Utc>",
            f.updated_at as "updated_at: DateTime<Utc>",
            f.created_by,
            f.deleted_at as "deleted_at: DateTime<Utc>"
        FROM file f
        JOIN arrangement a ON a.id = f.arrangement_id
        WHERE f.arrangement_id = $1
          AND f.deleted_at IS NOT NULL
          AND a.deleted_at IS NULL
          AND ($2::uuid IS NULL AND f.voice_id IS NULL OR f.voice_id = $2)
        ORDER BY f.deleted_at DESC, f.id ASC
        LIMIT $3 OFFSET $4
        "#,
        arrangement_id,
        voice_id,
        limit,
        offset,
    )
    .fetch_all(pool)
    .await?;

    let total = sqlx::query_scalar!(
        r#"
        SELECT count(*) as "count!"
        FROM file f
        JOIN arrangement a ON a.id = f.arrangement_id
        WHERE f.arrangement_id = $1
          AND f.deleted_at IS NOT NULL
          AND a.deleted_at IS NULL
          AND ($2::uuid IS NULL AND f.voice_id IS NULL OR f.voice_id = $2)
        "#,
        arrangement_id,
        voice_id,
    )
    .fetch_one(pool)
    .await?;

    Ok((rows, total))
}

/// Atomically replace a file: soft-delete `old_id` and insert a new row that
/// records `derived_from_file_id = old_id`-chain continuity, in ONE
/// transaction (docs/design.md: never in-place). The new row's
/// `derived_from_file_id` is carried from `new.derived_from_file_id` (callers
/// pass the source-of-derivation, not the replaced row — replacement is an
/// identity swap, not a derivation). Returns the new row.
pub async fn replace(
    pool: &PgPool,
    old_id: Uuid,
    new_id: Uuid,
    new: NewFile<'_>,
) -> Result<File, FileError> {
    let mut tx = pool.begin().await?;

    let deleted = sqlx::query!(
        r#"UPDATE file SET deleted_at = now(), updated_at = now()
           WHERE id = $1 AND deleted_at IS NULL"#,
        old_id,
    )
    .execute(&mut *tx)
    .await?;

    if deleted.rows_affected() == 0 {
        // Old row vanished concurrently; abort so we don't leave two live rows.
        // Surfaced as a 404, not a 500 (the target is simply gone).
        tx.rollback().await?;
        return Err(FileError::ReplaceTargetGone);
    }

    let row = sqlx::query_as!(
        File,
        r#"
        INSERT INTO file (
            id, arrangement_id, voice_id, name, format, mime_type,
            derived_from_file_id, conversion_quality, created_by
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
        RETURNING
            id, arrangement_id, voice_id, name, format as "format: FileFormat", mime_type,
            derived_from_file_id, conversion_quality as "conversion_quality: ConversionQuality",
            created_at as "created_at: DateTime<Utc>",
            updated_at as "updated_at: DateTime<Utc>",
            created_by,
            deleted_at as "deleted_at: DateTime<Utc>"
        "#,
        new_id,
        new.arrangement_id,
        new.voice_id,
        new.name,
        new.format.as_str(),
        new.mime_type,
        new.derived_from_file_id,
        new.conversion_quality.map(|q| q.as_str()),
        new.created_by,
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(map_write_error)?;

    tx.commit().await?;
    Ok(row)
}

/// Soft-delete a file (DB row hidden; MinIO object retained per docs/design.md:
/// "DB is source of truth for existence; MinIO versioning is content
/// history"). Returns `true` if a live row was hidden.
pub async fn soft_delete(pool: &PgPool, id: Uuid) -> Result<bool, sqlx::Error> {
    let res = sqlx::query!(
        r#"UPDATE file SET deleted_at = now(), updated_at = now()
           WHERE id = $1 AND deleted_at IS NULL"#,
        id,
    )
    .execute(pool)
    .await?;
    Ok(res.rows_affected() > 0)
}

/// Restore a soft-deleted file. If a *live* file already occupies the same
/// `(arrangement, voice, name, format)` slot — e.g. this row was replaced by a
/// newer upload — the partial unique index rejects the restore, surfaced as
/// [`FileError::Duplicate`] (the caller shows a "a current file already holds
/// that name/format" message). Returns `false` if no soft-deleted row matched.
///
/// Restoring adds a live file, so it is capped like [`create`]: a full
/// bucket refuses it with [`FileError::TooManyFiles`].
pub async fn undelete(pool: &PgPool, id: Uuid, max_files: u32) -> Result<bool, FileError> {
    let Some(target) = find_by_id_including_deleted(pool, id).await? else {
        return Ok(false); // no such file
    };
    if target.deleted_at.is_none() {
        return Ok(false); // already live
    }
    let mut tx = pool.begin().await?;
    check_room(&mut tx, target.arrangement_id, target.voice_id, max_files).await?;

    // The object at the derived key belongs to whichever file was written to
    // that `(arrangement, voice, name, format)` slot most recently. If a newer
    // file (live or since-deleted) took the slot, restoring THIS older row
    // would silently serve the newer file's bytes — refuse it.
    //
    // The guard is part of the UPDATE, not a preceding SELECT: as two
    // statements, an upload landing in the slot between them would slip past a
    // check that had already passed. Here the row is only revived if no newer
    // sibling exists at the instant of the write. The target's own columns are
    // read via subqueries rather than bound — the transitively-enabled sqlx
    // `time` feature would otherwise demand a `time::OffsetDateTime` for the
    // `created_at` param.
    //
    // The partial unique index still backstops the live-slot case; map its
    // violation to `Duplicate`.
    let res = sqlx::query!(
        r#"
        UPDATE file SET deleted_at = NULL, updated_at = now()
        WHERE id = $1
          AND deleted_at IS NOT NULL
          AND NOT EXISTS (
              SELECT 1 FROM file newer
              WHERE newer.arrangement_id = (SELECT arrangement_id FROM file WHERE id = $1)
                AND newer.voice_id IS NOT DISTINCT FROM (SELECT voice_id FROM file WHERE id = $1)
                AND newer.name = (SELECT name FROM file WHERE id = $1)
                AND newer.format = (SELECT format FROM file WHERE id = $1)
                AND newer.id <> $1
                AND newer.created_at > (SELECT created_at FROM file WHERE id = $1)
          )
        "#,
        id,
    )
    .execute(&mut *tx)
    .await
    .map_err(map_write_error)?;
    tx.commit().await?;
    if res.rows_affected() > 0 {
        return Ok(true);
    }

    // Nothing was restored. Re-read to say *why* — this classification races
    // with concurrent writes, but only the error message is at stake; the
    // decision not to restore was made atomically above.
    let Some(target) = find_by_id_including_deleted(pool, id).await? else {
        return Ok(false); // no such file
    };
    if target.deleted_at.is_none() {
        return Ok(false); // already live
    }
    Err(FileError::Superseded)
}

/// Whether an object version is recorded for a file other than `id`.
pub async fn is_version_of_another(
    pool: &PgPool,
    id: Uuid,
    version_id: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS (
               SELECT 1 FROM file WHERE storage_version_id = $2 AND id <> $1
           ) as "exists!""#,
        id,
        version_id,
    )
    .fetch_one(pool)
    .await
}

/// The last file stored under this name and exact type, live or deleted: the
/// one whose content the next write to that key covers.
pub async fn find_last_stored(
    pool: &PgPool,
    arrangement_id: Uuid,
    voice_id: Option<Uuid>,
    name: &str,
    mime_type: &str,
) -> Result<Option<File>, sqlx::Error> {
    sqlx::query_as!(
        File,
        r#"
        SELECT
            id, arrangement_id, voice_id, name, format as "format: FileFormat", mime_type,
            derived_from_file_id, conversion_quality as "conversion_quality: ConversionQuality",
            created_at as "created_at: DateTime<Utc>",
            updated_at as "updated_at: DateTime<Utc>",
            created_by,
            deleted_at as "deleted_at: DateTime<Utc>"
        FROM file
        WHERE arrangement_id = $1 AND voice_id IS NOT DISTINCT FROM $2
          AND name = $3 AND mime_type = $4
        ORDER BY created_at DESC, id DESC
        LIMIT 1
        "#,
        arrangement_id,
        voice_id,
        name,
        mime_type,
    )
    .fetch_optional(pool)
    .await
}

/// Record which object version holds a file's bytes, once they are stored
/// (#117).
pub async fn set_storage_version(
    pool: &PgPool,
    id: Uuid,
    version_id: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        r#"UPDATE file SET storage_version_id = $2 WHERE id = $1"#,
        id,
        version_id,
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// Record that a file's content is stored completely, and its size (#146).
pub async fn set_size(pool: &PgPool, id: Uuid, size: u64) -> Result<(), sqlx::Error> {
    sqlx::query!(
        r#"UPDATE file SET size = $2 WHERE id = $1"#,
        id,
        i64::try_from(size).unwrap_or(i64::MAX),
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// As [`set_size`], unless an upload has recorded it in the meantime.
pub async fn set_size_if_unknown(pool: &PgPool, id: Uuid, size: u64) -> Result<(), sqlx::Error> {
    sqlx::query!(
        r#"UPDATE file SET size = $2 WHERE id = $1 AND size IS NULL"#,
        id,
        i64::try_from(size).unwrap_or(i64::MAX),
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// At most `limit` live files without a size, by id after `after`.
pub async fn without_size(
    pool: &PgPool,
    after: Uuid,
    limit: i64,
) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT id FROM file
           WHERE size IS NULL AND deleted_at IS NULL AND id > $1
           ORDER BY id LIMIT $2"#,
        after,
        limit,
    )
    .fetch_all(pool)
    .await
}

/// The object version recorded for a file, if any.
pub async fn storage_version(pool: &PgPool, id: Uuid) -> Result<Option<String>, sqlx::Error> {
    Ok(
        sqlx::query_scalar!(r#"SELECT storage_version_id FROM file WHERE id = $1"#, id)
            .fetch_optional(pool)
            .await?
            .flatten(),
    )
}

/// As [`set_storage_version`], for a version found by asking the store what is
/// at the file's key now. Only while that content can be the file's own:
/// `known` is still what is recorded, no newer file used the key (a write
/// inserts its row *before* it overwrites the object), and the version is not
/// recorded for another file (a deleted voice's slug, and with it the key,
/// can be taken by a new voice).
pub async fn adopt_storage_version(
    pool: &PgPool,
    id: Uuid,
    known: Option<&str>,
    version_id: &str,
) -> Result<bool, sqlx::Error> {
    let res = sqlx::query!(
        r#"UPDATE file f SET storage_version_id = $3
           WHERE f.id = $1
             AND f.storage_version_id IS NOT DISTINCT FROM $2
             AND NOT EXISTS (
                 SELECT 1 FROM file n
                 WHERE n.arrangement_id = f.arrangement_id
                   AND n.voice_id IS NOT DISTINCT FROM f.voice_id
                   AND n.name = f.name AND n.mime_type = f.mime_type
                   AND (n.created_at, n.id) > (f.created_at, f.id))
             AND ($3 = 'null' OR NOT EXISTS (
                 SELECT 1 FROM file o
                 WHERE o.storage_version_id = $3 AND o.id <> f.id))"#,
        id,
        known,
        version_id,
    )
    .execute(pool)
    .await?;
    Ok(res.rows_affected() > 0)
}

/// One file of a slot's history, with what identifies its content in the
/// object store.
#[derive(Debug, Clone)]
pub struct SlotFile {
    pub id: Uuid,
    pub mime_type: String,
    pub storage_version_id: Option<String>,
    pub created_at: DateTime<Utc>,
    pub created_by: Option<Uuid>,
    /// Who stored it, for display.
    pub created_by_name: Option<String>,
    pub deleted_at: Option<DateTime<Utc>>,
}

/// Every file that was ever stored in `file`'s slot — the same arrangement,
/// voice, name and format — newest first, `file` itself included.
pub async fn list_slot(pool: &PgPool, file: &File) -> Result<Vec<SlotFile>, sqlx::Error> {
    sqlx::query_as!(
        SlotFile,
        r#"
        SELECT
            f.id, f.mime_type, f.storage_version_id,
            f.created_at as "created_at: DateTime<Utc>",
            f.created_by,
            u.display_name as "created_by_name?",
            f.deleted_at as "deleted_at: DateTime<Utc>"
        FROM file f
        LEFT JOIN "user" u ON u.id = f.created_by
        WHERE f.arrangement_id = $1
          AND f.voice_id IS NOT DISTINCT FROM $2
          AND f.name = $3 AND f.format = $4
        ORDER BY f.created_at DESC, f.id DESC
        "#,
        file.arrangement_id,
        file.voice_id,
        file.name,
        file.format.as_str(),
    )
    .fetch_all(pool)
    .await
}

/// Which of these removed files [`undelete`] would refuse because a newer file
/// has taken their slot. Those come back through their history instead.
pub async fn superseded(
    pool: &PgPool,
    ids: &[Uuid],
) -> Result<std::collections::HashSet<Uuid>, sqlx::Error> {
    Ok(sqlx::query_scalar!(
        r#"
        SELECT f.id FROM file f
        WHERE f.id = ANY($1)
          AND EXISTS (
              SELECT 1 FROM file newer
              WHERE newer.arrangement_id = f.arrangement_id
                AND newer.voice_id IS NOT DISTINCT FROM f.voice_id
                AND newer.name = f.name AND newer.format = f.format
                AND newer.id <> f.id
                AND newer.created_at > f.created_at
          )
        "#,
        ids,
    )
    .fetch_all(pool)
    .await?
    .into_iter()
    .collect())
}

/// Hard-delete a file **row** (no MinIO operation). Used to roll back a
/// never-written upload: the `create` inserted a row, then the byte stream
/// failed, so the row references no object and must vanish entirely — a
/// soft-delete would leave a restorable row pointing at nothing.
pub async fn hard_delete(pool: &PgPool, id: Uuid) -> Result<bool, sqlx::Error> {
    let res = sqlx::query!(r#"DELETE FROM file WHERE id = $1"#, id)
        .execute(pool)
        .await?;
    Ok(res.rows_affected() > 0)
}

/// Compensating action for a [`replace`] whose DB swap committed but whose
/// subsequent object upload failed: drop the just-inserted `new_id` row and
/// restore `old_id` as the live file, returning to the pre-replace state.
/// The new row is **deleted**, not soft-deleted: it stands for bytes that
/// never landed, so it must not appear as a restorable removed file (#109).
/// It goes *before* the old one is undeleted, so the partial unique index
/// never momentarily sees two live rows for the same key.
pub async fn restore_replaced(
    pool: &PgPool,
    old_id: Uuid,
    new_id: Uuid,
) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query!(r#"DELETE FROM file WHERE id = $1"#, new_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query!(
        r#"UPDATE file SET deleted_at = NULL, updated_at = now() WHERE id = $1"#,
        old_id,
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_stem_strips_directories_extension_and_whitespace() {
        assert_eq!(name_stem("part.pdf").as_deref(), Some("part"));
        // Directory components (from a hostile or path-preserving client) are
        // stripped so they can't inject path segments into the storage key.
        assert_eq!(name_stem("../../etc/passwd.pdf").as_deref(), Some("passwd"));
        assert_eq!(
            name_stem("sub\\dir\\part.musicxml").as_deref(),
            Some("part")
        );
        assert_eq!(name_stem("  Flute 1 .pdf ").as_deref(), Some("Flute 1"));
        // A name with no extension is still accepted (unlike split_filename).
        assert_eq!(name_stem("score").as_deref(), Some("score"));
        assert_eq!(name_stem("   "), None);
        assert_eq!(name_stem("/"), None);
    }

    #[test]
    fn mime_lookup_covers_the_four_formats() {
        assert_eq!(
            format_and_ext_for_mime("application/pdf"),
            Some((FileFormat::Pdf, "pdf"))
        );
        assert_eq!(
            format_and_ext_for_mime("application/vnd.recordare.musicxml+xml"),
            Some((FileFormat::MusicXml, "musicxml"))
        );
        assert_eq!(
            format_and_ext_for_mime("application/x-lilypond"),
            Some((FileFormat::LilyPond, "ly"))
        );
        assert_eq!(
            format_and_ext_for_mime("image/png"),
            Some((FileFormat::Image, "png"))
        );
        assert_eq!(
            format_and_ext_for_mime("image/jpeg"),
            Some((FileFormat::Image, "jpg"))
        );
        // charset parameter tolerated, case-insensitive.
        assert_eq!(
            format_and_ext_for_mime("APPLICATION/PDF; charset=binary"),
            Some((FileFormat::Pdf, "pdf"))
        );
        assert_eq!(format_and_ext_for_mime("application/zip"), None);
    }

    #[test]
    fn derived_key_distinguishes_voice_and_score() {
        assert_eq!(
            derived_key("acme", "bolero", Some("flute-1"), "part", "pdf"),
            "orgs/acme/arrangements/bolero/voices/flute-1/part.pdf"
        );
        assert_eq!(
            derived_key("acme", "bolero", None, "full-score", "pdf"),
            "orgs/acme/arrangements/bolero/score/full-score.pdf"
        );
    }
}
