# Adding or changing a `/v1` endpoint

The *rules* of the `/v1` contract — pagination, ETags, Problem Details,
sort/filter allowlists, UUID paths, `camelCase` — live in
[`design.md`](design.md) ("HTTP & REST API conventions") and
[`CLAUDE.md`](../CLAUDE.md) ("Implementation conventions"). This page is
only the *how*: which pieces of the codebase to reach for so a new endpoint
follows those rules. The OpenAPI spec (`/openapi.json`, rendered at `/docs`)
is the published contract and is built from the code, so the code is the
reference for anything this page does not say.

**The checklist is `lied/tests/openapi.rs`.** It builds the spec from the same
`v1::api_router` production serves and fails on anything below that can be
checked mechanically. Test names are quoted where a rule is pinned by one; read
the test rather than a restatement here.

## 1. Register the route through `routes!`

Each module under `lied/src/routes/` returns an `OpenApiRouter<AppState>` and
registers handlers with `utoipa_axum::routes!`, which adds the handler to axum
and to the OpenAPI document in one call. Handlers that share a URL path go in
one `routes!(…)`; the module's router is merged into `v1::api_router`.

- A handler without `#[utoipa::path]` cannot be passed to `routes!`.
- A bare `.route(…)` in a `/v1` module is refused
  (`no_v1_route_bypasses_openapi_registration`).
- A new or renamed path must be added to `EXPECTED_PATHS`
  (`path_set_matches_expected_exactly`). That edit is the review checkpoint.
- A new resource group gets its tag declared on `ApiDoc` in
  `lied/src/routes/openapi.rs`.

## 2. Annotate with `#[utoipa::path]`

- **Summary and description.** Set `summary` (non-empty:
  `every_operation_has_a_non_empty_summary`) and, where it helps, a
  `description`, written for the API consumer.
- **Parameters.** Path parameters are named as on the wire (`orgId`) and typed
  `Uuid` (`every_path_parameter_is_a_uuid`). Mutations guarded by `If-Match`
  declare it as a required `Header` parameter.
- **Query parameters are the contract.** Declare every query parameter the
  handler reads, `filter[…]` keys included, each as its own `Query`
  parameter. The `routes::query_contract` middleware refuses any key an
  operation does not declare with a 400 (#126), so an undeclared parameter
  the handler reads is refused too, and its tests fail
  (`every_operation_refuses_query_parameters_it_does_not_declare`). A
  paginated list (`limit`) also takes `sort` (`every_paginated_list_takes_a_sort`),
  with an allowlist and a documented default.
- **Security.** Authenticated operations declare
  `security(("bearer" = []), ("session" = []))`. An operation that also
  admits anonymous callers says so with an empty `()` entry (or `security()`
  for no auth at all), and must be listed in `ANONYMOUS_OPERATIONS`
  (`only_allowlisted_operations_admit_anonymous_callers`).
  Take the user through `BearerOrSession`: it also enforces the CSRF header on
  cookie-authenticated writes (design.md, CSRF), so a handler that reads the
  session itself must check it the same way (`csrf::verify_header`, as
  `POST /v1/tokens` does through its `SessionCsrf` guard).
  A device token (#147) is refused by every operation that is not in
  `DEVICE_OPERATIONS`; add one there only if a reader app needs it.
- **Success responses.** At least one `2xx`
  (`every_operation_has_at_least_one_2xx_response`). Lists return
  `body = inline(Page<T>)`; single-entity reads and writes declare the `ETag`
  response header. File uploads use `request_body(content = UploadForm,
  content_type = "multipart/form-data")` (`lied/src/routes/files.rs`).
- **Error responses.** Compose them from the profile types in
  `lied/src/routes/openapi.rs`, listing only what the handler can actually
  return:

  | Profile | Statuses | Use when |
  |---|---|---|
  | `CommonErrors` | 401, 429, 500 | every authenticated operation (`authenticated_operations_declare_common_errors`) |
  | `Validation400` | 400 | any path/query parameter or body (`operations_with_parameters_declare_400`) |
  | `JsonBodyErrors` | 413, 415 | any JSON body, together with `Validation400` (`operations_with_a_json_body_declare_its_rejections`) |
  | `PayloadTooLarge413`, `UnsupportedMedia415` | 413, 415 | multipart uploads |
  | `Forbidden403` | 403 | a role or ownership check |
  | `NotFound404` | 404 | an addressed entity or parent that may be absent |
  | `Conflict409` | 409 | a unique constraint or business invariant |
  | `PreconditionErrors` | 412, 428 | an `If-Match`-guarded write: 412 stale or malformed, 428 missing (every `PATCH`, and every guarded DELETE: `if_match_guards_declare_the_header_and_412_and_428`) |
  | `Range416` | 416 | a `Range`-honouring download |

  Every error body is `ProblemDetails`
  (`error_responses_use_problem_details_schema`); the profiles already do this.
- **Schemas.** DTOs derive `ToSchema` with `#[serde(rename_all = "camelCase")]`
  (`schema_properties_are_camel_case`).
- **Schema names.** A resource schema is the resource (`Arrangement`), never
  `…Response` (`no_schema_is_called_a_response`); if the Rust type needs the
  suffix to stay apart from the domain struct, set `#[schema(as = …)]`. A
  request body is `<Verb><Resource>Request`
  (`request_schemas_are_named_after_their_resource`).
- **Fixed vocabularies** are enums in requests and responses, declared with
  `text_enum!` (`domain/mod.rs`) next to the entity, so column, wire and
  contract share one list (`fixed_vocabularies_are_enums`).
- **Metadata.** A resource with `updatedAt` also has `createdBy`. No
  `deletedAt`: `/v1` serves live rows only. A collection item's id is
  `collectionItemId` in bodies, `{itemId}` in paths
  (`metadata_fields_are_consistent`).
- **Previews.** The dry run of an action is `GET <action path>/preview`.

## 3. Extract with the Problem Details wrappers

axum's own extractors reject a bad request in plain text. In `/v1` use:

- `routes::json::ApiJson<T>` for JSON bodies;
- `routes::params::{ApiPath, ApiQuery}` for path and query parameters,
  conventionally imported as `ApiPath as Path, ApiQuery as Query`. `clippy.toml`
  forbids `axum::extract::{Path, Query}`, so CI catches a slip;
- `routes::params::ApiListQuery<T>` on a list endpoint that takes filters:
  it yields the control parameters (`params: T`) and the raw `filter[…]`
  pairs (`filters`, for `listing::resolve_filters`) from one decoding pass.
  Do not read the raw URI for filters.

## 4. ETags and guarded writes

Helpers in `lied/src/listing.rs`:

- `etag_response` / `etag_response_status` — a JSON response carrying the
  entity's `ETag`.
- `require_if_match(&headers, current.updated_at)?` — the read-time
  `If-Match` check: `428` when the header is missing, `412` when it is
  stale or malformed (#126). (`check_if_match` is the bare comparison the
  console's hidden-field forms use.)
- `version_of` — the version to hand the domain write.
- `stale_or_gone` — when the guarded write matches no row, re-read the entity
  to answer `412` (it is still there) or `404` (it is gone).

The domain write itself re-checks the version in its SQL, so two writers
holding one ETag cannot both succeed. The contract for those functions is the
"Guarded writes" section of the module docs in `lied/src/domain/mod.rs`;
`update_collection` in `lied/src/routes/collections.rs` is a complete example
of the handler side.

## 5. `PATCH` bodies

`PATCH` is a partial update (design.md, issue #23). Give it its own body type,
separate from the create body, with `deny_unknown_fields` and every field
optional (`patch_request_bodies_have_no_required_fields`). The helpers are in
`lied/src/routes/patch.rs` (module docs state the rules): `present_or_null` to
tell an omitted nullable field from an explicit `null`, `reject_blank` for
required text fields, and `changed_fields` for the audit diff. A body that
changes nothing returns the current entity without writing.

## 6. Keep logic in `domain/*`

Handlers authorize, extract, call a `domain/*` function, audit and respond.
Business rules belong in `domain/*` so the console and any later consumer
(design.md, "MCP server") call the same functions instead of going through
HTTP.

## 7. Update the contract snapshot

`docs/openapi.json` is the served spec, committed. After any change that alters
the API, run `just openapi` and commit the result; `openapi_snapshot_is_current`
fails until you do, and the diff is what reviewers read to see the contract
change. Then `just check`.

## 8. Do not break installed apps

A reader app on somebody's phone cannot be fixed from here, and every band
updates its server when it likes. So within `/v1` things are only added
([app-design.md](app-design.md#versions)); a real break becomes `/v2`. CI compares
`docs/openapi.json` with the base branch and fails on a breaking change; run
`just api-compat` for the same locally.

| Fine | Breaking |
|---|---|
| a new operation | an operation, field, parameter or enum value removed or renamed, deprecated before or not |
| a new field in a response | a response field that may now be null or missing, or has another type |
| a new optional request field or parameter | a new required one, or an optional one that becomes required |
| a new value in an enum a client receives | an error status that is no longer documented: clients act on them |

**A new enum value is not breaking**, because the opposite would freeze every
status and type for good. In return a client must cope with values it does not
know: show the thing without them, or leave it out. The reader app does.

**Announce what an app has to know beforehand.** The other way round, a new app
meets an old server, and Lied refuses requests it does not know. So whatever a
reader app *sends* that is new, an operation, a field or a parameter, gets a name in
`Feature` (`lied/src/routes/v1.rs`), which `GET /v1` lists; one name for what
belongs together. A new field in a response needs none: the app sees that it is
missing. A name stays for good, and an app that finds no list assumes that the
server has none of them. There is no version number to compare: what a name means
holds for every build.

The check sees the contract, not the behaviour: a field that keeps its name and
type but means something else, a new sort order, or a validation that is only in
the code breaks clients just as well. That is for the review.

**An exception** goes into `tool/api-compat/exceptions.txt`, with its reason, in
the same pull request. `tool/api-compat/levels.txt` holds the rules, and
`selftest.py` beside it an example of each line of the table. The tool is
[oasdiff](https://github.com/oasdiff/oasdiff) (Apache-2.0), used in CI only and
pinned by digest.
