//! File upload / download for arrangements and voices (issue #7).
//!
//! Streamed end-to-end to/from MinIO ([`crate::storage`]); the MinIO object
//! key is derived from the entity tree ([`crate::domain::file`]). Routes
//! mirror the nesting of the entities:
//!   - full-score files: `/v1/orgs/{org}/arrangements/{arr}/files[/{file}]`
//!   - voice files:      `/v1/orgs/{org}/arrangements/{arr}/voices/{voice}/files[/{file}]`
//!
//! Both POST (create) and PUT (replace) are `owner`/`archivist`-gated and
//! audited; GET (download/list) requires at least `musician`, or, for a
//! voice's files only, a guest's part assignment on that voice (#99). The upload
//! routes disable axum's default body limit and instead enforce
//! `LIED_MAX_UPLOAD_BYTES` while streaming (→ 413).

use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Multipart, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Serialize;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::auth::authz::{require_org_role_v1, require_score_reader_v1, require_voice_reader_v1};
use crate::auth::extractors::BearerOrSession;
use crate::domain::audit_log::{audit, AuditContext};
use crate::domain::membership::Role;
use crate::domain::{arrangement, file, voice};
use crate::error::AppError;
use crate::file_history;
use crate::file_service;
use crate::listing;
use crate::pagination::{Page, PageParams};
use crate::routes::openapi::{
    CommonErrors, Conflict409, Forbidden403, NotFound404, PayloadTooLarge413, Range416,
    UnsupportedMedia415, Validation400,
};
use crate::routes::RequestId;
// Problem Details on a bad parameter (issue #66); see `routes::params`.
use crate::routes::params::{ApiListQuery, ApiPath as Path, ApiQuery as Query};
use crate::state::AppState;
use crate::storage::{self, StorageError};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_score_files, upload_score_file))
        .routes(routes!(
            download_score_file,
            replace_score_file,
            delete_score_file
        ))
        .routes(routes!(list_voice_files, upload_voice_file))
        .routes(routes!(
            download_voice_file,
            replace_voice_file,
            delete_voice_file
        ))
        .routes(routes!(list_score_file_versions))
        .routes(routes!(download_score_file_version))
        .routes(routes!(restore_score_file_version))
        .routes(routes!(list_voice_file_versions))
        .routes(routes!(download_voice_file_version))
        .routes(routes!(restore_voice_file_version))
        // Uploads stream to MinIO with a manual byte ceiling, so the default
        // 2 MiB extractor limit must be lifted on these routes only.
        .layer(DefaultBodyLimit::disable())
}

/// Metadata about a stored file (score or voice).
#[derive(Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(as = File)]
pub(crate) struct FileResponse {
    pub id: Uuid,
    pub arrangement_id: Uuid,
    pub voice_id: Option<Uuid>,
    pub name: String,
    pub format: file::FileFormat,
    pub mime_type: String,
    pub derived_from_file_id: Option<Uuid>,
    pub conversion_quality: Option<file::ConversionQuality>,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
    pub created_by: Option<Uuid>,
}

impl From<file::File> for FileResponse {
    fn from(f: file::File) -> Self {
        Self {
            id: f.id,
            arrangement_id: f.arrangement_id,
            voice_id: f.voice_id,
            name: f.name,
            format: f.format,
            mime_type: f.mime_type,
            derived_from_file_id: f.derived_from_file_id,
            conversion_quality: f.conversion_quality,
            created_at: f.created_at,
            updated_at: f.updated_at,
            created_by: f.created_by,
        }
    }
}

/// Multipart upload body: a single `file` part with a `filename` and a
/// recognised `Content-Type`.
///
/// Documented here as the OpenAPI `requestBody` schema for upload/replace
/// endpoints; the actual extraction is done by axum's [`Multipart`] extractor.
#[derive(utoipa::ToSchema)]
#[allow(dead_code)]
pub struct UploadForm {
    /// The file bytes (multipart part named `file`).
    #[schema(format = Binary, content_media_type = "application/octet-stream")]
    file: String,
}

// ---------------------------------------------------------------------------
// Scoping helpers — verify org ownership through the arrangement (and, for
// voice files, that the voice belongs to the arrangement). Mirrors the
// cross-org lesson from issue #6: a file has no org of its own.
// ---------------------------------------------------------------------------

async fn scope_arrangement(
    state: &AppState,
    org_id: Uuid,
    arr_id: Uuid,
) -> Result<arrangement::Arrangement, AppError> {
    let a = arrangement::find_by_id(&state.db, arr_id)
        .await?
        .ok_or(AppError::NotFound)?;
    if a.organization_id != org_id {
        return Err(AppError::NotFound);
    }
    Ok(a)
}

/// Verify a voice belongs to the (org-scoped) arrangement and is live.
async fn scope_voice(state: &AppState, arr_id: Uuid, voice_id: Uuid) -> Result<(), AppError> {
    let v = voice::find_by_id(&state.db, voice_id)
        .await?
        .ok_or(AppError::NotFound)?;
    if v.arrangement_id != arr_id {
        return Err(AppError::NotFound);
    }
    Ok(())
}

fn upload_error_to_app_error(err: file_service::UploadError) -> AppError {
    use file_service::UploadError as E;
    match err {
        E::UnsupportedMime(mime) => {
            AppError::UnsupportedMediaType(format!("mime type '{mime}' is not a stored format"))
        }
        // A corrupt stored row, not a client error: 500, not 415.
        E::StoredMimeUnknown(mime) => AppError::Internal(anyhow::anyhow!(
            "stored file has an unrecognized mime type '{mime}'"
        )),
        E::EmptyName => AppError::Validation(field_report("file", "missing filename")),
        E::FormatMismatch { expected } => AppError::Conflict(format!(
            "a replacement must keep the original's format {expected}; upload a new file instead"
        )),
        E::Duplicate => {
            AppError::Conflict("a file with this name and format already exists here".to_string())
        }
        E::NotFound | E::ReplaceTargetGone => AppError::NotFound,
        E::TooLarge { limit } => AppError::PayloadTooLarge(format!(
            "upload exceeds the maximum allowed size of {limit} bytes"
        )),
        // A count, not a payload size: 409 (the voice's state), not 413.
        E::TooManyFiles { limit } => AppError::Conflict(format!(
            "this voice already holds the maximum of {limit} files; delete one or replace an existing file"
        )),
        E::Db(e) => AppError::Database(e),
        E::Storage(message) => {
            AppError::Internal(anyhow::anyhow!("object storage error: {message}"))
        }
    }
}

fn storage_error_to_app_error(err: StorageError) -> AppError {
    match err {
        StorageError::TooLarge { limit } => AppError::PayloadTooLarge(format!(
            "upload exceeds the maximum allowed size of {limit} bytes"
        )),
        StorageError::NotFound => AppError::NotFound,
        StorageError::InvalidRange => {
            AppError::RangeNotSatisfiable("the requested Range cannot be satisfied".to_string())
        }
        StorageError::Upstream | StorageError::S3(_) => {
            AppError::Internal(anyhow::anyhow!("object storage error: {err}"))
        }
    }
}

fn field_report(field: &str, msg: &str) -> garde::Report {
    let mut report = garde::Report::new();
    report.append(garde::Path::new(field), garde::Error::new(msg.to_string()));
    report
}

/// Adapt an axum multipart `Field` to the storage layer's [`ChunkSource`].
impl storage::ChunkSource for axum::extract::multipart::Field<'_> {
    async fn next_chunk(&mut self) -> Result<Option<axum::body::Bytes>, StorageError> {
        self.chunk().await.map_err(|_| StorageError::Upstream)
    }
}

// ---------------------------------------------------------------------------
// Upload (POST) — shared logic for voice and score files.
// ---------------------------------------------------------------------------

async fn do_upload(
    state: AppState,
    auth: BearerOrSession,
    request_id: Uuid,
    org_id: Uuid,
    arr_id: Uuid,
    voice_id: Option<Uuid>,
    mut multipart: Multipart,
) -> Result<Response, AppError> {
    require_org_role_v1(&state, &auth, org_id, Role::Archivist).await?;
    scope_arrangement(&state, org_id, arr_id).await?;
    if let Some(vid) = voice_id {
        scope_voice(&state, arr_id, vid).await?;
    }

    // Find the first multipart part that carries a file (has a filename), then
    // hand it to the shared store service (same logic as the /admin console).
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|_| AppError::Validation(field_report("file", "malformed multipart body")))?
    {
        let Some(file_name) = field.file_name().map(str::to_string) else {
            continue;
        };
        let mime = field
            .content_type()
            .map(str::to_string)
            .unwrap_or_else(|| "application/octet-stream".to_string());

        let stored = file_service::store_upload(
            &state,
            arr_id,
            voice_id,
            &file_name,
            &mime,
            Some(auth.user.id),
            field,
        )
        .await
        .map_err(upload_error_to_app_error)?;

        audit(
            &state.db,
            &AuditContext {
                actor_user_id: Some(auth.user.id),
                org_id: Some(org_id),
                request_id: Some(request_id),
            },
            "file.create",
            "file",
            Some(stored.file.id),
            serde_json::json!({
                "name": stored.file.name,
                "format": stored.file.format,
                "key": stored.key,
                "bytes": stored.bytes,
            }),
        )
        .await;
        return Ok((StatusCode::CREATED, Json(FileResponse::from(stored.file))).into_response());
    }

    Err(AppError::Validation(field_report(
        "file",
        "no file part in the multipart body",
    )))
}

/// Upload a full-score file to an arrangement (owner/archivist only).
///
/// The request body must be `multipart/form-data` with a single part that
/// carries a recognised `Content-Type` (see the format table in docs/design.md).
/// The file is streamed directly to MinIO — server memory per upload is a
/// fixed chunk buffer, not proportional to file size.
///
/// An arrangement whose full score already holds `LIED_MAX_FILES_PER_VOICE`
/// live files refuses a new one with `409`; replace an existing file instead.
#[utoipa::path(
    post,
    path = "/orgs/{orgId}/arrangements/{arrangementId}/files",
    tag = "files",
    summary = "Upload a full-score file",
    params(
        ("orgId"         = Uuid, Path, description = "Organization ID"),
        ("arrangementId" = Uuid, Path, description = "Arrangement ID"),
    ),
    security(("bearer" = []), ("session" = [])),
    request_body(content = UploadForm, content_type = "multipart/form-data"),
    responses(
        (status = 201, description = "File uploaded", body = FileResponse),
        CommonErrors,
        Validation400,
        Forbidden403,
        NotFound404,
        Conflict409,
        UnsupportedMedia415,
        PayloadTooLarge413,
    )
)]
async fn upload_score_file(
    auth: BearerOrSession,
    State(state): State<AppState>,
    RequestId(request_id): RequestId,
    Path((org_id, arr_id)): Path<(Uuid, Uuid)>,
    multipart: Multipart,
) -> Result<Response, AppError> {
    do_upload(state, auth, request_id, org_id, arr_id, None, multipart).await
}

/// Upload a voice file (owner/archivist only).
///
/// The request body must be `multipart/form-data` with a single part that
/// carries a recognised `Content-Type`.
///
/// A voice that already holds `LIED_MAX_FILES_PER_VOICE` live files refuses a
/// new one with `409`; replace an existing file instead.
#[utoipa::path(
    post,
    path = "/orgs/{orgId}/arrangements/{arrangementId}/voices/{voiceId}/files",
    tag = "files",
    summary = "Upload a voice file",
    params(
        ("orgId"         = Uuid, Path, description = "Organization ID"),
        ("arrangementId" = Uuid, Path, description = "Arrangement ID"),
        ("voiceId"       = Uuid, Path, description = "Voice ID"),
    ),
    security(("bearer" = []), ("session" = [])),
    request_body(content = UploadForm, content_type = "multipart/form-data"),
    responses(
        (status = 201, description = "File uploaded", body = FileResponse),
        CommonErrors,
        Validation400,
        Forbidden403,
        NotFound404,
        Conflict409,
        UnsupportedMedia415,
        PayloadTooLarge413,
    )
)]
async fn upload_voice_file(
    auth: BearerOrSession,
    State(state): State<AppState>,
    RequestId(request_id): RequestId,
    Path((org_id, arr_id, voice_id)): Path<(Uuid, Uuid, Uuid)>,
    multipart: Multipart,
) -> Result<Response, AppError> {
    do_upload(
        state,
        auth,
        request_id,
        org_id,
        arr_id,
        Some(voice_id),
        multipart,
    )
    .await
}

// ---------------------------------------------------------------------------
// Download (GET one) — streamed, Range-aware.
// ---------------------------------------------------------------------------

/// Read access to a voice's files (`voice_id`) or the arrangement's full
/// score (`None`), by the caller's read scope (#119): a voice's files are open
/// to whoever reads the voice (staff, an archive-reading musician, or a
/// musician or guest with a live part assignment on it, #99); the full score
/// only to staff and archive-reading musicians, as over WebDAV.
async fn require_file_reader(
    state: &AppState,
    auth: &BearerOrSession,
    org_id: Uuid,
    arr_id: Uuid,
    voice_id: Option<Uuid>,
) -> Result<(), AppError> {
    match voice_id {
        Some(voice_id) => require_voice_reader_v1(state, auth, org_id, arr_id, voice_id)
            .await
            .map(|_| ()),
        None => require_score_reader_v1(state, auth, org_id)
            .await
            .map(|_| ()),
    }
}

async fn do_download(
    state: AppState,
    auth: BearerOrSession,
    org_id: Uuid,
    arr_id: Uuid,
    voice_id: Option<Uuid>,
    file_id: Uuid,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    require_file_reader(&state, &auth, org_id, arr_id, voice_id).await?;
    scope_arrangement(&state, org_id, arr_id).await?;

    let f = file::find_by_id(&state.db, file_id)
        .await?
        .ok_or(AppError::NotFound)?;
    if f.arrangement_id != arr_id || f.voice_id != voice_id {
        return Err(AppError::NotFound);
    }

    let slugs = file::resolve_path_slugs(&state.db, arr_id, voice_id)
        .await?
        .ok_or(AppError::NotFound)?;
    let (_format, ext) = file::format_and_ext_for_mime(&f.mime_type)
        .ok_or_else(|| AppError::Internal(anyhow::anyhow!("stored file has unknown mime")))?;
    let key = file::derived_key(
        &slugs.org_slug,
        &slugs.arrangement_slug,
        slugs.voice_slug.as_deref(),
        &f.name,
        ext,
    );

    stream_object(&state, &key, None, &f.mime_type, &headers).await
}

/// Stream an object (one version of it, if named) as the response body,
/// honoring `Range`.
async fn stream_object(
    state: &AppState,
    key: &str,
    version_id: Option<&str>,
    mime_type: &str,
    headers: &HeaderMap,
) -> Result<Response, AppError> {
    let range = headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);

    let obj = storage::get_object_version(
        &state.s3,
        &state.config.s3_bucket,
        key,
        version_id,
        range.as_deref(),
    )
    .await
    .map_err(storage_error_to_app_error)?;

    let status = if obj.content_range.is_some() {
        StatusCode::PARTIAL_CONTENT
    } else {
        StatusCode::OK
    };

    let reader = obj.body.into_async_read();
    let stream = tokio_util::io::ReaderStream::new(reader);
    let mut response = Response::builder()
        .status(status)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_TYPE, mime_type);

    if let Some(len) = obj.content_length {
        response = response.header(header::CONTENT_LENGTH, len);
    }
    if let Some(cr) = obj.content_range {
        response = response.header(header::CONTENT_RANGE, cr);
    }

    response
        .body(Body::from_stream(stream))
        .map_err(|e| AppError::Internal(anyhow::anyhow!("failed to build response: {e}")))
}

/// Download a full-score file (staff, or any musician if the org opened its
/// archive: `musiciansReadArchive`). Supports HTTP `Range`.
#[utoipa::path(
    get,
    path = "/orgs/{orgId}/arrangements/{arrangementId}/files/{fileId}",
    tag = "files",
    summary = "Download a full-score file",
    params(
        ("orgId"         = Uuid,           Path,   description = "Organization ID"),
        ("arrangementId" = Uuid,           Path,   description = "Arrangement ID"),
        ("fileId"        = Uuid,           Path,   description = "File ID"),
        ("Range"         = Option<String>, Header, 
            description = "Byte-range request (e.g. `bytes=0-1023`). Returns 206 Partial Content."),
    ),
    security(("bearer" = []), ("session" = [])),
    responses(
        (status = 200, description = "Full file body",
            content_type = "application/octet-stream",
            headers(
                ("Content-Type"   = String,  description = "MIME type of the stored file"),
                ("Accept-Ranges"  = String,  description = "Always `bytes`"),
                ("Content-Length" = u64,     description = "File size in bytes"),
            )),
        (status = 206, description = "Partial content (Range satisfied)",
            content_type = "application/octet-stream",
            headers(("Content-Range" = String, description = "Satisfied byte range"))),
        CommonErrors,
        Validation400,
        Forbidden403,
        NotFound404,
        Range416,
    )
)]
async fn download_score_file(
    auth: BearerOrSession,
    State(state): State<AppState>,
    Path((org_id, arr_id, file_id)): Path<(Uuid, Uuid, Uuid)>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    do_download(state, auth, org_id, arr_id, None, file_id, headers).await
}

/// Download a voice file (whoever may read the voice: staff, a musician of an
/// open archive, or a part assignment on this voice). Supports HTTP `Range`.
#[utoipa::path(
    get,
    path = "/orgs/{orgId}/arrangements/{arrangementId}/voices/{voiceId}/files/{fileId}",
    tag = "files",
    summary = "Download a voice file",
    params(
        ("orgId"         = Uuid,           Path,   description = "Organization ID"),
        ("arrangementId" = Uuid,           Path,   description = "Arrangement ID"),
        ("voiceId"       = Uuid,           Path,   description = "Voice ID"),
        ("fileId"        = Uuid,           Path,   description = "File ID"),
        ("Range"         = Option<String>, Header, 
            description = "Byte-range request (e.g. `bytes=0-1023`). Returns 206 Partial Content."),
    ),
    security(("bearer" = []), ("session" = [])),
    responses(
        (status = 200, description = "Full file body",
            content_type = "application/octet-stream",
            headers(
                ("Content-Type"   = String, description = "MIME type of the stored file"),
                ("Accept-Ranges"  = String, description = "Always `bytes`"),
                ("Content-Length" = u64,    description = "File size in bytes"),
            )),
        (status = 206, description = "Partial content (Range satisfied)",
            content_type = "application/octet-stream",
            headers(("Content-Range" = String, description = "Satisfied byte range"))),
        CommonErrors,
        Validation400,
        Forbidden403,
        NotFound404,
        Range416,
    )
)]
async fn download_voice_file(
    auth: BearerOrSession,
    State(state): State<AppState>,
    Path((org_id, arr_id, voice_id, file_id)): Path<(Uuid, Uuid, Uuid, Uuid)>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    do_download(
        state,
        auth,
        org_id,
        arr_id,
        Some(voice_id),
        file_id,
        headers,
    )
    .await
}

// ---------------------------------------------------------------------------
// List (GET many).
// ---------------------------------------------------------------------------

#[derive(serde::Deserialize)]
struct ListQuery {
    limit: Option<u32>,
    offset: Option<u32>,
    sort: Option<String>,
}

/// The `format` filter's value: a [`file::FileFormat`], or empty for none.
fn format_filter(filters: &[(String, String)]) -> Result<Option<file::FileFormat>, AppError> {
    let Some((_, value)) = filters.iter().find(|(field, _)| field == "format") else {
        return Ok(None);
    };
    match value.as_str() {
        "" => Ok(None),
        value => file::FileFormat::parse(value)
            .map(Some)
            .ok_or_else(|| AppError::field("filter[format]", &file::FileFormat::expected())),
    }
}

async fn do_list(
    state: AppState,
    auth: BearerOrSession,
    org_id: Uuid,
    arr_id: Uuid,
    voice_id: Option<Uuid>,
    ApiListQuery {
        params: q,
        filters: raw_filters,
    }: ApiListQuery<ListQuery>,
) -> Result<Json<Page<FileResponse>>, AppError> {
    require_file_reader(&state, &auth, org_id, arr_id, voice_id).await?;
    scope_arrangement(&state, org_id, arr_id).await?;
    if let Some(vid) = voice_id {
        scope_voice(&state, arr_id, vid).await?;
    }

    let (limit, offset) = PageParams {
        limit: q.limit,
        offset: q.offset,
    }
    .resolve(state.config.default_page_size, state.config.max_page_size);
    let (sort_column, sort_direction) =
        listing::resolve_sort(q.sort.as_deref(), file::SORT_ALLOWLIST, file::DEFAULT_SORT)
            .map_err(AppError::Validation)?;
    let filters = listing::resolve_filters(&raw_filters, file::FILTER_ALLOWLIST)
        .map_err(AppError::Validation)?;
    let format = format_filter(&filters)?;

    let (items, total) = file::list_sorted(
        &state.db,
        arr_id,
        voice_id,
        i64::from(limit),
        i64::from(offset),
        sort_column,
        sort_direction,
        format,
    )
    .await?;

    Ok(Json(Page {
        items: items.into_iter().map(FileResponse::from).collect(),
        total,
        limit,
        offset,
    }))
}

/// List full-score files for an arrangement (staff, or any musician if the
/// org opened its archive: `musiciansReadArchive`).
#[utoipa::path(
    get,
    path = "/orgs/{orgId}/arrangements/{arrangementId}/files",
    tag = "files",
    summary = "List full-score files",
    params(
        ("orgId"         = Uuid,        Path,  description = "Organization ID"),
        ("arrangementId" = Uuid,        Path,  description = "Arrangement ID"),
        ("limit"         = Option<u32>, Query, description = "Page size (default 50, max 200)"),
        ("offset"        = Option<u32>, Query, description = "Page offset"),
        ("sort"          = Option<String>, Query,
            description = "Sort as `field`, `field:asc` or `field:desc` (a bare field sorts ascending). Allowed fields: `createdAt` (default, descending), `name`."),
        ("filter[format]" = Option<String>, Query,
            description = "Filter by format: `lilypond`, `musicxml`, `pdf`, `image`"),
    ),
    security(("bearer" = []), ("session" = [])),
    responses(
        (status = 200, description = "Paginated file list",
            body = inline(Page<FileResponse>)),
        CommonErrors,
        Validation400,
        Forbidden403,
        NotFound404,
    )
)]
async fn list_score_files(
    auth: BearerOrSession,
    State(state): State<AppState>,
    Path((org_id, arr_id)): Path<(Uuid, Uuid)>,
    query: ApiListQuery<ListQuery>,
) -> Result<Json<Page<FileResponse>>, AppError> {
    do_list(state, auth, org_id, arr_id, None, query).await
}

/// List voice files for a specific voice (whoever may read the voice: staff,
/// a musician of an open archive, or a part assignment on this voice).
#[utoipa::path(
    get,
    path = "/orgs/{orgId}/arrangements/{arrangementId}/voices/{voiceId}/files",
    tag = "files",
    summary = "List voice files",
    params(
        ("orgId"         = Uuid,        Path,  description = "Organization ID"),
        ("arrangementId" = Uuid,        Path,  description = "Arrangement ID"),
        ("voiceId"       = Uuid,        Path,  description = "Voice ID"),
        ("limit"         = Option<u32>, Query, description = "Page size (default 50, max 200)"),
        ("offset"        = Option<u32>, Query, description = "Page offset"),
        ("sort"          = Option<String>, Query,
            description = "Sort as `field`, `field:asc` or `field:desc` (a bare field sorts ascending). Allowed fields: `createdAt` (default, descending), `name`."),
        ("filter[format]" = Option<String>, Query,
            description = "Filter by format: `lilypond`, `musicxml`, `pdf`, `image`"),
    ),
    security(("bearer" = []), ("session" = [])),
    responses(
        (status = 200, description = "Paginated file list",
            body = inline(Page<FileResponse>)),
        CommonErrors,
        Validation400,
        Forbidden403,
        NotFound404,
    )
)]
async fn list_voice_files(
    auth: BearerOrSession,
    State(state): State<AppState>,
    Path((org_id, arr_id, voice_id)): Path<(Uuid, Uuid, Uuid)>,
    query: ApiListQuery<ListQuery>,
) -> Result<Json<Page<FileResponse>>, AppError> {
    do_list(state, auth, org_id, arr_id, Some(voice_id), query).await
}

// ---------------------------------------------------------------------------
// Replace (PUT) — new row + soft-delete old in one txn; bytes overwrite the
// same derived key (MinIO versions the content).
//
// No `If-Match` here or on delete: a file row is never edited in place, so
// its id is its version. Replacing or deleting acts on that exact row, and
// only while it is live — a second concurrent replace or delete of the same
// id finds it already gone and gets 404 (issue #64).
// ---------------------------------------------------------------------------

// Internal shared helper with a deliberately flat path/auth parameter list;
// the two thin axum wrappers below supply them from the extracted path.
#[allow(clippy::too_many_arguments)]
async fn do_replace(
    state: AppState,
    auth: BearerOrSession,
    request_id: Uuid,
    org_id: Uuid,
    arr_id: Uuid,
    voice_id: Option<Uuid>,
    file_id: Uuid,
    mut multipart: Multipart,
) -> Result<Response, AppError> {
    require_org_role_v1(&state, &auth, org_id, Role::Archivist).await?;
    scope_arrangement(&state, org_id, arr_id).await?;

    let old = file::find_by_id(&state.db, file_id)
        .await?
        .ok_or(AppError::NotFound)?;
    if old.arrangement_id != arr_id || old.voice_id != voice_id {
        return Err(AppError::NotFound);
    }

    // Find the file part and hand it to the shared store service (the identity
    // swap, format/extension check, provenance preservation, and rollback all
    // live there — same logic as the /admin console).
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|_| AppError::Validation(field_report("file", "malformed multipart body")))?
    {
        if field.file_name().is_none() {
            continue;
        }
        let new_mime = field
            .content_type()
            .map(str::to_string)
            .unwrap_or_else(|| "application/octet-stream".to_string());

        let stored =
            file_service::store_replacement(&state, &old, &new_mime, Some(auth.user.id), field)
                .await
                .map_err(upload_error_to_app_error)?;

        audit(
            &state.db,
            &AuditContext {
                actor_user_id: Some(auth.user.id),
                org_id: Some(org_id),
                request_id: Some(request_id),
            },
            "file.replace",
            "file",
            Some(stored.file.id),
            serde_json::json!({
                "replaced": old.id,
                "name": old.name,
                "key": stored.key,
                "bytes": stored.bytes,
            }),
        )
        .await;

        return Ok((StatusCode::OK, Json(FileResponse::from(stored.file))).into_response());
    }

    Err(AppError::Validation(field_report(
        "file",
        "no file part in the multipart body",
    )))
}

/// Replace a full-score file in-place (owner/archivist).
///
/// The replacement must carry the same `Content-Type` as the original. A
/// format change requires uploading a new file instead. The MinIO object key
/// is unchanged; the overwritten content stays available for a while as a
/// version (`…/files/{fileId}/versions`).
#[utoipa::path(
    put,
    path = "/orgs/{orgId}/arrangements/{arrangementId}/files/{fileId}",
    tag = "files",
    summary = "Replace a full-score file",
    params(
        ("orgId"         = Uuid, Path, description = "Organization ID"),
        ("arrangementId" = Uuid, Path, description = "Arrangement ID"),
        ("fileId"        = Uuid, Path, description = "File ID to replace"),
    ),
    security(("bearer" = []), ("session" = [])),
    request_body(content = UploadForm, content_type = "multipart/form-data"),
    responses(
        (status = 200, description = "File replaced", body = FileResponse),
        CommonErrors,
        Validation400,
        Forbidden403,
        NotFound404,
        Conflict409,
        UnsupportedMedia415,
        PayloadTooLarge413,
    )
)]
async fn replace_score_file(
    auth: BearerOrSession,
    State(state): State<AppState>,
    RequestId(request_id): RequestId,
    Path((org_id, arr_id, file_id)): Path<(Uuid, Uuid, Uuid)>,
    multipart: Multipart,
) -> Result<Response, AppError> {
    do_replace(
        state, auth, request_id, org_id, arr_id, None, file_id, multipart,
    )
    .await
}

/// Replace a voice file in-place (owner/archivist).
#[utoipa::path(
    put,
    path = "/orgs/{orgId}/arrangements/{arrangementId}/voices/{voiceId}/files/{fileId}",
    tag = "files",
    summary = "Replace a voice file",
    params(
        ("orgId"         = Uuid, Path, description = "Organization ID"),
        ("arrangementId" = Uuid, Path, description = "Arrangement ID"),
        ("voiceId"       = Uuid, Path, description = "Voice ID"),
        ("fileId"        = Uuid, Path, description = "File ID to replace"),
    ),
    security(("bearer" = []), ("session" = [])),
    request_body(content = UploadForm, content_type = "multipart/form-data"),
    responses(
        (status = 200, description = "File replaced", body = FileResponse),
        CommonErrors,
        Validation400,
        Forbidden403,
        NotFound404,
        Conflict409,
        UnsupportedMedia415,
        PayloadTooLarge413,
    )
)]
async fn replace_voice_file(
    auth: BearerOrSession,
    State(state): State<AppState>,
    RequestId(request_id): RequestId,
    Path((org_id, arr_id, voice_id, file_id)): Path<(Uuid, Uuid, Uuid, Uuid)>,
    multipart: Multipart,
) -> Result<Response, AppError> {
    do_replace(
        state,
        auth,
        request_id,
        org_id,
        arr_id,
        Some(voice_id),
        file_id,
        multipart,
    )
    .await
}

// ---------------------------------------------------------------------------
// Delete (DELETE) — soft-delete; MinIO object retained.
// ---------------------------------------------------------------------------

async fn do_delete(
    state: AppState,
    auth: BearerOrSession,
    request_id: Uuid,
    org_id: Uuid,
    arr_id: Uuid,
    voice_id: Option<Uuid>,
    file_id: Uuid,
) -> Result<StatusCode, AppError> {
    require_org_role_v1(&state, &auth, org_id, Role::Archivist).await?;
    scope_arrangement(&state, org_id, arr_id).await?;

    let f = file::find_by_id(&state.db, file_id)
        .await?
        .ok_or(AppError::NotFound)?;
    if f.arrangement_id != arr_id || f.voice_id != voice_id {
        return Err(AppError::NotFound);
    }

    let deleted = file_service::delete(&state, &f).await?;
    if !deleted {
        return Err(AppError::NotFound);
    }

    audit(
        &state.db,
        &AuditContext {
            actor_user_id: Some(auth.user.id),
            org_id: Some(org_id),
            request_id: Some(request_id),
        },
        "file.soft_delete",
        "file",
        Some(file_id),
        serde_json::json!({ "name": f.name, "format": f.format }),
    )
    .await;

    Ok(StatusCode::NO_CONTENT)
}

/// Soft-delete a full-score file (owner/archivist).
///
/// The content is kept, and restoring one of the file's versions
/// (`…/files/{fileId}/versions`) brings it back.
#[utoipa::path(
    delete,
    path = "/orgs/{orgId}/arrangements/{arrangementId}/files/{fileId}",
    tag = "files",
    summary = "Soft-delete a full-score file",
    params(
        ("orgId"         = Uuid, Path, description = "Organization ID"),
        ("arrangementId" = Uuid, Path, description = "Arrangement ID"),
        ("fileId"        = Uuid, Path, description = "File ID"),
    ),
    security(("bearer" = []), ("session" = [])),
    responses(
        (status = 204, description = "File soft-deleted"),
        CommonErrors,
        Validation400,
        Forbidden403,
        NotFound404,
    )
)]
async fn delete_score_file(
    auth: BearerOrSession,
    State(state): State<AppState>,
    RequestId(request_id): RequestId,
    Path((org_id, arr_id, file_id)): Path<(Uuid, Uuid, Uuid)>,
) -> Result<StatusCode, AppError> {
    do_delete(state, auth, request_id, org_id, arr_id, None, file_id).await
}

/// Soft-delete a voice file (owner/archivist).
#[utoipa::path(
    delete,
    path = "/orgs/{orgId}/arrangements/{arrangementId}/voices/{voiceId}/files/{fileId}",
    tag = "files",
    summary = "Soft-delete a voice file",
    params(
        ("orgId"         = Uuid, Path, description = "Organization ID"),
        ("arrangementId" = Uuid, Path, description = "Arrangement ID"),
        ("voiceId"       = Uuid, Path, description = "Voice ID"),
        ("fileId"        = Uuid, Path, description = "File ID"),
    ),
    security(("bearer" = []), ("session" = [])),
    responses(
        (status = 204, description = "File soft-deleted"),
        CommonErrors,
        Validation400,
        Forbidden403,
        NotFound404,
    )
)]
async fn delete_voice_file(
    auth: BearerOrSession,
    State(state): State<AppState>,
    RequestId(request_id): RequestId,
    Path((org_id, arr_id, voice_id, file_id)): Path<(Uuid, Uuid, Uuid, Uuid)>,
) -> Result<StatusCode, AppError> {
    do_delete(
        state,
        auth,
        request_id,
        org_id,
        arr_id,
        Some(voice_id),
        file_id,
    )
    .await
}

// ---------------------------------------------------------------------------
// Versions (#117): the older contents bucket versioning still keeps.
// ---------------------------------------------------------------------------

/// One version of a file: the current one, or older content that can still be
/// restored.
#[derive(Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FileVersion {
    /// The id of the file that had this content; the version's id in the
    /// paths below `versions`.
    pub id: Uuid,
    pub mime_type: String,
    /// Bytes; `null` if the store did not say.
    pub size: Option<u64>,
    /// When this content was stored, and by whom.
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub created_by: Option<Uuid>,
    /// Whether this is the live file. None is when the file was deleted.
    pub is_current: bool,
    /// When the content will be given up and the version can no longer be
    /// restored. `null` if nothing has taken its place yet, or if the server
    /// keeps old versions forever. Set on the current file only if other
    /// content was stored over it; restoring it then puts it right.
    pub expires_at: Option<chrono::DateTime<chrono::Utc>>,
}

impl From<file_history::Version> for FileVersion {
    fn from(v: file_history::Version) -> Self {
        Self {
            id: v.id,
            mime_type: v.mime_type,
            size: v.size,
            created_at: v.created_at,
            created_by: v.created_by,
            is_current: v.is_current,
            expires_at: v.expires_at,
        }
    }
}

/// `(org, arrangement, voice, file)` of a versions path; no voice for the
/// full score.
type FilePath = (Uuid, Uuid, Option<Uuid>, Uuid);

/// The file a versions path names, removed ones included: the history of a
/// deleted file is how it comes back. Open to whoever may replace the file.
async fn scope_file_history(
    state: &AppState,
    auth: &BearerOrSession,
    (org_id, arr_id, voice_id, file_id): FilePath,
) -> Result<file::File, AppError> {
    require_org_role_v1(state, auth, org_id, Role::Archivist).await?;
    scope_arrangement(state, org_id, arr_id).await?;
    file::find_by_id_including_deleted(&state.db, file_id)
        .await?
        .filter(|f| f.arrangement_id == arr_id && f.voice_id == voice_id)
        .ok_or(AppError::NotFound)
}

async fn do_list_versions(
    state: AppState,
    auth: BearerOrSession,
    path: FilePath,
    q: ListQuery,
) -> Result<Json<Page<FileVersion>>, AppError> {
    let f = scope_file_history(&state, &auth, path).await?;
    let (limit, offset) = PageParams {
        limit: q.limit,
        offset: q.offset,
    }
    .resolve(state.config.default_page_size, state.config.max_page_size);
    let (_, direction) = listing::resolve_sort(
        q.sort.as_deref(),
        file_history::SORT_ALLOWLIST,
        file_history::DEFAULT_SORT,
    )
    .map_err(AppError::Validation)?;
    // What is still kept is only known after asking the store, so the page is
    // cut here and not in SQL.
    let mut versions = file_history::list(&state, &f)
        .await
        .map_err(upload_error_to_app_error)?;
    if matches!(direction, listing::SortDirection::Asc) {
        versions.reverse();
    }
    let total = i64::try_from(versions.len()).unwrap_or(i64::MAX);
    Ok(Json(Page {
        items: versions
            .into_iter()
            .skip(offset as usize)
            .take(limit as usize)
            .map(FileVersion::from)
            .collect(),
        total,
        limit,
        offset,
    }))
}

async fn do_download_version(
    state: AppState,
    auth: BearerOrSession,
    path: FilePath,
    version_id: Uuid,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let f = scope_file_history(&state, &auth, path).await?;
    let version = file_history::find(&state, &f, version_id)
        .await
        .map_err(upload_error_to_app_error)?
        .ok_or(AppError::NotFound)?;
    stream_object(
        &state,
        &version.key,
        version.storage_version_id.as_deref(),
        &version.mime_type,
        &headers,
    )
    .await
}

async fn do_restore_version(
    state: AppState,
    auth: BearerOrSession,
    request_id: Uuid,
    path: FilePath,
    version_id: Uuid,
) -> Result<Json<FileResponse>, AppError> {
    use file_history::RestoreError;

    let f = scope_file_history(&state, &auth, path).await?;
    let by = AuditContext {
        actor_user_id: Some(auth.user.id),
        org_id: Some(path.0),
        request_id: Some(request_id),
    };
    let restored = file_history::restore(&state, &f, version_id, by)
        .await
        .map_err(|err| match err {
            RestoreError::Gone => AppError::NotFound,
            RestoreError::AlreadyCurrent => {
                AppError::Conflict("this version is the current file already".to_string())
            }
            RestoreError::Changed => AppError::Conflict(
                "the file changed meanwhile; list its versions again".to_string(),
            ),
            RestoreError::Write(e) => upload_error_to_app_error(e),
        })?;
    Ok(Json(FileResponse::from(restored.stored.file)))
}

/// List a full-score file's versions, newest first (owner/archivist).
///
/// The current file and every older content that is still kept: what a
/// replacement overwrote or a delete removed stays for
/// `LIED_S3_VERSION_RETENTION_DAYS` (default 30), until its `expiresAt`.
/// Versions whose content is gone are not listed.
#[utoipa::path(
    get,
    path = "/orgs/{orgId}/arrangements/{arrangementId}/files/{fileId}/versions",
    tag = "files",
    summary = "List a full-score file's versions",
    params(
        ("orgId"         = Uuid, Path, description = "Organization ID"),
        ("arrangementId" = Uuid, Path, description = "Arrangement ID"),
        ("fileId"        = Uuid, Path, description = "File ID: the current file, one it replaced, or a deleted one"),
        ("limit"         = Option<u32>, Query, description = "Page size (default 50, max 200)"),
        ("offset"        = Option<u32>, Query, description = "Page offset"),
        ("sort"          = Option<String>, Query,
            description = "Sort as `field`, `field:asc` or `field:desc` (a bare field sorts ascending). Allowed fields: `createdAt` (default, descending)."),
    ),
    security(("bearer" = []), ("session" = [])),
    responses(
        (status = 200, description = "Paginated list of versions", body = Page<FileVersion>),
        CommonErrors,
        Validation400,
        Forbidden403,
        NotFound404,
    )
)]
async fn list_score_file_versions(
    auth: BearerOrSession,
    State(state): State<AppState>,
    Path((org_id, arr_id, file_id)): Path<(Uuid, Uuid, Uuid)>,
    Query(q): Query<ListQuery>,
) -> Result<Json<Page<FileVersion>>, AppError> {
    do_list_versions(state, auth, (org_id, arr_id, None, file_id), q).await
}

/// Download one version of a full-score file (owner/archivist), to look at it
/// before restoring it. Supports HTTP `Range`.
#[utoipa::path(
    get,
    path = "/orgs/{orgId}/arrangements/{arrangementId}/files/{fileId}/versions/{versionId}",
    tag = "files",
    summary = "Download a version of a full-score file",
    params(
        ("orgId"         = Uuid, Path, description = "Organization ID"),
        ("arrangementId" = Uuid, Path, description = "Arrangement ID"),
        ("fileId"        = Uuid, Path, description = "File ID: the current file, one it replaced, or a deleted one"),
        ("versionId"     = Uuid, Path, description = "Version ID, from the version list"),
        ("Range"         = Option<String>, Header,
            description = "Byte-range request (e.g. `bytes=0-1023`). Returns 206 Partial Content."),
    ),
    security(("bearer" = []), ("session" = [])),
    responses(
        (status = 200, description = "Full file body",
            content_type = "application/octet-stream",
            headers(
                ("Content-Type"   = String, description = "MIME type of the stored file"),
                ("Accept-Ranges"  = String, description = "Always `bytes`"),
                ("Content-Length" = u64,    description = "File size in bytes"),
            )),
        (status = 206, description = "Partial content (Range satisfied)",
            content_type = "application/octet-stream",
            headers(("Content-Range" = String, description = "Satisfied byte range"))),
        CommonErrors,
        Validation400,
        Forbidden403,
        NotFound404,
        Range416,
    )
)]
async fn download_score_file_version(
    auth: BearerOrSession,
    State(state): State<AppState>,
    Path((org_id, arr_id, file_id, version_id)): Path<(Uuid, Uuid, Uuid, Uuid)>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    do_download_version(
        state,
        auth,
        (org_id, arr_id, None, file_id),
        version_id,
        headers,
    )
    .await
}

/// Restore an older version of a full-score file (owner/archivist).
///
/// Works like a replacement: the old content becomes a new current file, with
/// a new id, and the file it takes over from becomes a version in turn. A
/// deleted file comes back the same way. `404` if the version's content is no
/// longer kept; `409` if it is the current file already, if the file changed
/// meanwhile, or if a deleted file would take the voice past
/// `LIED_MAX_FILES_PER_VOICE`.
#[utoipa::path(
    post,
    path = "/orgs/{orgId}/arrangements/{arrangementId}/files/{fileId}/versions/{versionId}/restore",
    tag = "files",
    summary = "Restore a version of a full-score file",
    params(
        ("orgId"         = Uuid, Path, description = "Organization ID"),
        ("arrangementId" = Uuid, Path, description = "Arrangement ID"),
        ("fileId"        = Uuid, Path, description = "File ID: the current file, one it replaced, or a deleted one"),
        ("versionId"     = Uuid, Path, description = "Version ID, from the version list"),
    ),
    security(("bearer" = []), ("session" = [])),
    responses(
        (status = 200, description = "Version restored: the new current file", body = FileResponse),
        CommonErrors,
        Validation400,
        Forbidden403,
        NotFound404,
        Conflict409,
    )
)]
async fn restore_score_file_version(
    auth: BearerOrSession,
    State(state): State<AppState>,
    RequestId(request_id): RequestId,
    Path((org_id, arr_id, file_id, version_id)): Path<(Uuid, Uuid, Uuid, Uuid)>,
) -> Result<Json<FileResponse>, AppError> {
    do_restore_version(
        state,
        auth,
        request_id,
        (org_id, arr_id, None, file_id),
        version_id,
    )
    .await
}

/// List a voice file's versions, newest first (owner/archivist).
///
/// The current file and every older content that is still kept: what a
/// replacement overwrote or a delete removed stays for
/// `LIED_S3_VERSION_RETENTION_DAYS` (default 30), until its `expiresAt`.
/// Versions whose content is gone are not listed.
#[utoipa::path(
    get,
    path = "/orgs/{orgId}/arrangements/{arrangementId}/voices/{voiceId}/files/{fileId}/versions",
    tag = "files",
    summary = "List a voice file's versions",
    params(
        ("orgId"         = Uuid, Path, description = "Organization ID"),
        ("arrangementId" = Uuid, Path, description = "Arrangement ID"),
        ("voiceId"       = Uuid, Path, description = "Voice ID"),
        ("fileId"        = Uuid, Path, description = "File ID: the current file, one it replaced, or a deleted one"),
        ("limit"         = Option<u32>, Query, description = "Page size (default 50, max 200)"),
        ("offset"        = Option<u32>, Query, description = "Page offset"),
        ("sort"          = Option<String>, Query,
            description = "Sort as `field`, `field:asc` or `field:desc` (a bare field sorts ascending). Allowed fields: `createdAt` (default, descending)."),
    ),
    security(("bearer" = []), ("session" = [])),
    responses(
        (status = 200, description = "Paginated list of versions", body = Page<FileVersion>),
        CommonErrors,
        Validation400,
        Forbidden403,
        NotFound404,
    )
)]
async fn list_voice_file_versions(
    auth: BearerOrSession,
    State(state): State<AppState>,
    Path((org_id, arr_id, voice_id, file_id)): Path<(Uuid, Uuid, Uuid, Uuid)>,
    Query(q): Query<ListQuery>,
) -> Result<Json<Page<FileVersion>>, AppError> {
    do_list_versions(state, auth, (org_id, arr_id, Some(voice_id), file_id), q).await
}

/// Download one version of a voice file (owner/archivist), to look at it
/// before restoring it. Supports HTTP `Range`.
#[utoipa::path(
    get,
    path = "/orgs/{orgId}/arrangements/{arrangementId}/voices/{voiceId}/files/{fileId}/versions/{versionId}",
    tag = "files",
    summary = "Download a version of a voice file",
    params(
        ("orgId"         = Uuid, Path, description = "Organization ID"),
        ("arrangementId" = Uuid, Path, description = "Arrangement ID"),
        ("voiceId"       = Uuid, Path, description = "Voice ID"),
        ("fileId"        = Uuid, Path, description = "File ID: the current file, one it replaced, or a deleted one"),
        ("versionId"     = Uuid, Path, description = "Version ID, from the version list"),
        ("Range"         = Option<String>, Header,
            description = "Byte-range request (e.g. `bytes=0-1023`). Returns 206 Partial Content."),
    ),
    security(("bearer" = []), ("session" = [])),
    responses(
        (status = 200, description = "Full file body",
            content_type = "application/octet-stream",
            headers(
                ("Content-Type"   = String, description = "MIME type of the stored file"),
                ("Accept-Ranges"  = String, description = "Always `bytes`"),
                ("Content-Length" = u64,    description = "File size in bytes"),
            )),
        (status = 206, description = "Partial content (Range satisfied)",
            content_type = "application/octet-stream",
            headers(("Content-Range" = String, description = "Satisfied byte range"))),
        CommonErrors,
        Validation400,
        Forbidden403,
        NotFound404,
        Range416,
    )
)]
async fn download_voice_file_version(
    auth: BearerOrSession,
    State(state): State<AppState>,
    Path((org_id, arr_id, voice_id, file_id, version_id)): Path<(Uuid, Uuid, Uuid, Uuid, Uuid)>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    do_download_version(
        state,
        auth,
        (org_id, arr_id, Some(voice_id), file_id),
        version_id,
        headers,
    )
    .await
}

/// Restore an older version of a voice file (owner/archivist).
///
/// Works like a replacement: the old content becomes a new current file, with
/// a new id, and the file it takes over from becomes a version in turn. A
/// deleted file comes back the same way. `404` if the version's content is no
/// longer kept; `409` if it is the current file already, if the file changed
/// meanwhile, or if a deleted file would take the voice past
/// `LIED_MAX_FILES_PER_VOICE`.
#[utoipa::path(
    post,
    path = "/orgs/{orgId}/arrangements/{arrangementId}/voices/{voiceId}/files/{fileId}/versions/{versionId}/restore",
    tag = "files",
    summary = "Restore a version of a voice file",
    params(
        ("orgId"         = Uuid, Path, description = "Organization ID"),
        ("arrangementId" = Uuid, Path, description = "Arrangement ID"),
        ("voiceId"       = Uuid, Path, description = "Voice ID"),
        ("fileId"        = Uuid, Path, description = "File ID: the current file, one it replaced, or a deleted one"),
        ("versionId"     = Uuid, Path, description = "Version ID, from the version list"),
    ),
    security(("bearer" = []), ("session" = [])),
    responses(
        (status = 200, description = "Version restored: the new current file", body = FileResponse),
        CommonErrors,
        Validation400,
        Forbidden403,
        NotFound404,
        Conflict409,
    )
)]
async fn restore_voice_file_version(
    auth: BearerOrSession,
    State(state): State<AppState>,
    RequestId(request_id): RequestId,
    Path((org_id, arr_id, voice_id, file_id, version_id)): Path<(Uuid, Uuid, Uuid, Uuid, Uuid)>,
) -> Result<Json<FileResponse>, AppError> {
    do_restore_version(
        state,
        auth,
        request_id,
        (org_id, arr_id, Some(voice_id), file_id),
        version_id,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::upload_error_to_app_error;
    use crate::file_service::UploadError;
    use axum::http::StatusCode;
    use axum::response::IntoResponse;

    fn status_of(err: UploadError) -> StatusCode {
        upload_error_to_app_error(err).into_response().status()
    }

    #[test]
    fn a_bad_upload_blames_the_client_but_a_corrupt_stored_row_does_not() {
        // The client sent a media type we don't store: their problem, 415.
        assert_eq!(
            status_of(UploadError::UnsupportedMime("text/plain".to_string())),
            StatusCode::UNSUPPORTED_MEDIA_TYPE
        );
        // The *stored* row carries a mime that isn't in the lookup table — it
        // passed that same table on write, so this is our data bug. Reporting
        // 415 would blame the caller for a media type they never sent.
        assert_eq!(
            status_of(UploadError::StoredMimeUnknown(
                "application/whatever".to_string()
            )),
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }

    #[test]
    fn the_remaining_store_failures_keep_their_documented_statuses() {
        assert_eq!(
            status_of(UploadError::EmptyName),
            StatusCode::BAD_REQUEST,
            "a nameless part is a malformed request"
        );
        assert_eq!(
            status_of(UploadError::FormatMismatch {
                expected: "pdf (.pdf)".to_string()
            }),
            StatusCode::CONFLICT
        );
        assert_eq!(status_of(UploadError::Duplicate), StatusCode::CONFLICT);
        assert_eq!(status_of(UploadError::NotFound), StatusCode::NOT_FOUND);
        assert_eq!(
            status_of(UploadError::ReplaceTargetGone),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            status_of(UploadError::TooLarge { limit: 1024 }),
            StatusCode::PAYLOAD_TOO_LARGE
        );
        assert_eq!(
            status_of(UploadError::Storage("connection reset".to_string())),
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }
}
