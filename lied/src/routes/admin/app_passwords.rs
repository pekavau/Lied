//! `/admin/app-passwords` — the caller's own WebDAV app passwords (issue #88).
//!
//! WebDAV is how musicians reach their parts, and an app password is how they
//! authenticate to it. Before this page the only way to mint one was
//! `POST /v1/app-passwords`, so a musician — who has no console workspace —
//! needed an API client before they could mount anything. This page needs no
//! org role: any logged-in user manages their own credentials here, through
//! the same `domain::app_password` functions and audit actions as `/v1`.
//!
//! Creating answers with the page itself rather than a redirect: the
//! plaintext exists only in this response (the server keeps a hash), so it
//! cannot survive a round trip.

use axum::extract::{Host, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Form, Router};
use maud::{html, Markup, PreEscaped};
use serde::Deserialize;
use tower_sessions::Session;
use uuid::Uuid;

use super::layout;
use crate::auth::csrf;
use crate::auth::extractors::AuthSession;
use crate::domain::app_password::{self, AppPasswordError};
use crate::domain::audit_log::{audit, AuditContext};
use crate::domain::user::User;
use crate::routes::RequestId;
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/app-passwords", get(list_page).post(create_submit))
        .route("/app-passwords/:id/revoke", post(revoke_submit))
        .route("/app-passwords/:id/delete", post(delete_submit))
}

/// Copies a field to the clipboard. The buttons are hidden until this runs, so
/// without JavaScript the page is the same minus the buttons, and the fields
/// can be selected by hand. `navigator.clipboard` exists only on https and
/// localhost; a self-hosted Lied is often plain http, hence `execCommand`.
const COPY_SCRIPT: &str = r#"
for (const button of document.querySelectorAll('button[data-copy]')) {
  const field = document.getElementById(button.dataset.copy);
  button.hidden = false;
  field.addEventListener('focus', () => field.select());
  button.addEventListener('click', async () => {
    let copied = false;
    if (navigator.clipboard) {
      try { await navigator.clipboard.writeText(field.value); copied = true; } catch (e) {}
    }
    if (!copied) {
      field.focus();
      field.setSelectionRange(0, field.value.length);
      try { copied = document.execCommand('copy'); } catch (e) {}
    }
    button.textContent = copied ? 'Copied' : 'Not copied: please select and copy it';
  });
}
"#;

/// A read-only value with a copy button ([`COPY_SCRIPT`]).
fn copy_field(id: &str, label: &str, value: &str) -> Markup {
    html! {
        p {
            label { (label) " "
                input type="text" id=(id) value=(value) size="60" readonly
                    autocomplete="off" autocapitalize="off" spellcheck="false";
            }
            " "
            button type="button" data-copy=(id) hidden { "Copy" }
        }
    }
}

/// The address a device is pointed at, as this browser reached the server:
/// the host it asked for (`X-Forwarded-Host` behind a proxy) and https if the
/// proxy says so or the deployment is configured for it.
fn my_parts_address(state: &AppState, headers: &HeaderMap, host: Option<Host>) -> Option<String> {
    let Host(host) = host?;
    // Chained proxies append theirs: the first is the one the browser asked.
    let host = host.split(',').next().unwrap_or_default().trim();
    let forwarded_https = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').next())
        .is_some_and(|proto| proto.trim().eq_ignore_ascii_case("https"));
    let scheme = if forwarded_https || state.config.secure_cookies {
        "https"
    } else {
        "http"
    };
    Some(format!("{scheme}://{host}/my-parts/"))
}

/// What the page shows above the list after a create attempt.
enum Notice {
    None,
    /// A new password: its name and the plaintext, shown this once.
    Created {
        name: String,
        token: String,
    },
    Error(String),
}

async fn render(
    state: &AppState,
    session: &Session,
    user: &User,
    address: Option<&str>,
    status: StatusCode,
    notice: Notice,
) -> Response {
    let token = csrf::ensure_token(session).await.unwrap_or_default();
    let passwords = match app_password::list_for_user(&state.db, user.id).await {
        Ok(rows) => rows,
        Err(error) => {
            tracing::error!(%error, "failed to list app passwords");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Html("<p class=\"error\">Could not load your app passwords.</p>"),
            )
                .into_response();
        }
    };
    let when = |at: chrono::DateTime<chrono::Utc>| at.format("%Y-%m-%d %H:%M UTC").to_string();

    let body = html! {
        h2 { "App passwords" }
        p {
            "An app password lets a WebDAV client — your tablet's reader, your "
            "computer's file manager, MuseScore — open your parts. Give each "
            "device its own, so losing one means revoking one."
        }
        p {
            "Sign in with your username and the app password, not with the "
            "password you use here. The parts assigned to you are at this address:"
        }
        (copy_field("webdav-address", "Address", address.unwrap_or("/my-parts/")))
        (copy_field("webdav-username", "Username", &user.username))
        p class="muted" {
            "On the same server, the "
            "music of your organizations is under " code { "/orgs/" } " and your "
            "private library under " code { "/users/" (user.slug) "/library/" } "."
        }
        @match &notice {
            Notice::Created { name, token: plaintext } => {
                div class="notice" {
                    p {
                        "Created " strong { (name) } ". Copy it now — it is shown "
                        "only this once and cannot be retrieved later:"
                    }
                    (copy_field("webdav-password", "App password", plaintext))
                }
            }
            Notice::Error(message) => { p class="error" { (message) } }
            Notice::None => {}
        }
        form method="post" action="/admin/app-passwords" {
            (layout::csrf_field(&token))
            fieldset {
                legend { "New app password" }
                label { "Device name " input type="text" name="name" required placeholder="iPad in rehearsal room"; }
                button type="submit" { "Create" }
            }
        }
        @if passwords.is_empty() {
            p class="muted" { "You have no app passwords yet." }
        } @else {
            table {
                thead { tr { th { "Name" } th { "Starts with" } th { "Created" } th { "Last used" } th { "" } } }
                tbody {
                    @for p in &passwords {
                        tr {
                            td { (p.name) }
                            td { code { (p.prefix) "…" } }
                            td { (when(p.created_at)) }
                            td {
                                @match p.last_used_at {
                                    Some(at) => { (when(at)) }
                                    None => { span class="muted" { "never" } }
                                }
                            }
                            td {
                                @match p.revoked_at {
                                    Some(at) => {
                                        span class="muted" { "revoked " (when(at)) } " "
                                        form class="inline" method="post" action={ "/admin/app-passwords/" (p.id) "/delete" } {
                                            (layout::csrf_field(&token))
                                            button type="submit" { "Delete" }
                                        }
                                    }
                                    None => {
                                        form class="inline" method="post" action={ "/admin/app-passwords/" (p.id) "/revoke" } {
                                            (layout::csrf_field(&token))
                                            button type="submit" { "Revoke" }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        // A constant of this file, without any user input.
        script { (PreEscaped(COPY_SCRIPT)) }
    };
    (
        status,
        Html(layout::page("App passwords", &user.display_name, body).into_string()),
    )
        .into_response()
}

/// `GET /admin/app-passwords` — the caller's app passwords and a create form.
async fn list_page(
    State(state): State<AppState>,
    session: Session,
    auth: Option<AuthSession>,
    host: Option<Host>,
    headers: HeaderMap,
) -> Response {
    let Some(AuthSession(user)) = auth else {
        return Redirect::to("/admin/login").into_response();
    };
    let address = my_parts_address(&state, &headers, host);
    render(
        &state,
        &session,
        &user,
        address.as_deref(),
        StatusCode::OK,
        Notice::None,
    )
    .await
}

#[derive(Deserialize)]
struct CreateForm {
    name: String,
}

/// `POST /admin/app-passwords` — mint one and show its plaintext once.
async fn create_submit(
    State(state): State<AppState>,
    session: Session,
    auth: Option<AuthSession>,
    RequestId(request_id): RequestId,
    host: Option<Host>,
    headers: HeaderMap,
    Form(form): Form<CreateForm>,
) -> Response {
    let Some(AuthSession(user)) = auth else {
        return Redirect::to("/admin/login").into_response();
    };
    let address = my_parts_address(&state, &headers, host);
    let address = address.as_deref();
    let name = form.name.trim();
    if name.is_empty() {
        let notice = Notice::Error("Give the app password a name.".to_string());
        return render(
            &state,
            &session,
            &user,
            address,
            StatusCode::BAD_REQUEST,
            notice,
        )
        .await;
    }

    match app_password::issue(&state.db, user.id, name).await {
        Ok((summary, token)) => {
            audit(
                &state.db,
                &AuditContext {
                    actor_user_id: Some(user.id),
                    org_id: None,
                    request_id: Some(request_id),
                },
                "auth.app_password_created",
                "app_password",
                Some(summary.id),
                serde_json::json!({ "name": summary.name, "prefix": summary.prefix }),
            )
            .await;
            let notice = Notice::Created {
                name: summary.name,
                token,
            };
            render(
                &state,
                &session,
                &user,
                address,
                StatusCode::CREATED,
                notice,
            )
            .await
        }
        Err(AppPasswordError::DuplicateName) => {
            let notice = Notice::Error(format!(
                "You already have an app password named \u{201c}{name}\u{201d}. \
                 Choose another name, or revoke that one first."
            ));
            render(
                &state,
                &session,
                &user,
                address,
                StatusCode::CONFLICT,
                notice,
            )
            .await
        }
        Err(error) => {
            tracing::error!(%error, "failed to create app password");
            let notice = Notice::Error("Could not create the app password.".to_string());
            render(
                &state,
                &session,
                &user,
                address,
                StatusCode::INTERNAL_SERVER_ERROR,
                notice,
            )
            .await
        }
    }
}

/// `POST /admin/app-passwords/{id}/revoke` — revoke one of the caller's own.
/// Someone else's id, or one already revoked, is a 404: the query is scoped
/// to the caller, so another user's password is indistinguishable from none.
async fn revoke_submit(
    State(state): State<AppState>,
    auth: Option<AuthSession>,
    RequestId(request_id): RequestId,
    Path(id): Path<Uuid>,
) -> Response {
    let Some(AuthSession(user)) = auth else {
        return Redirect::to("/admin/login").into_response();
    };
    match app_password::revoke(&state.db, id, user.id).await {
        Ok(true) => {
            audit(
                &state.db,
                &AuditContext {
                    actor_user_id: Some(user.id),
                    org_id: None,
                    request_id: Some(request_id),
                },
                "auth.app_password_revoked",
                "app_password",
                Some(id),
                serde_json::json!({}),
            )
            .await;
            Redirect::to("/admin/app-passwords").into_response()
        }
        Ok(false) => (
            StatusCode::NOT_FOUND,
            Html("<p class=\"error\">App password not found.</p>"),
        )
            .into_response(),
        Err(error) => {
            tracing::error!(%error, "failed to revoke app password");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Html("<p class=\"error\">Could not revoke the app password.</p>"),
            )
                .into_response()
        }
    }
}

/// `POST /admin/app-passwords/{id}/delete` — remove one of the caller's own
/// revoked app passwords from the list (#150). An active one is a 404, like
/// someone else's: it has to be revoked first, so that tidying up cuts off no
/// device.
async fn delete_submit(
    State(state): State<AppState>,
    auth: Option<AuthSession>,
    RequestId(request_id): RequestId,
    Path(id): Path<Uuid>,
) -> Response {
    let Some(AuthSession(user)) = auth else {
        return Redirect::to("/admin/login").into_response();
    };
    match app_password::delete_revoked(&state.db, id, user.id).await {
        Ok(Some(deleted)) => {
            audit(
                &state.db,
                &AuditContext {
                    actor_user_id: Some(user.id),
                    org_id: None,
                    request_id: Some(request_id),
                },
                "auth.app_password_deleted",
                "app_password",
                Some(id),
                serde_json::json!({ "name": deleted.name, "prefix": deleted.prefix }),
            )
            .await;
            Redirect::to("/admin/app-passwords").into_response()
        }
        Ok(None) => (
            StatusCode::NOT_FOUND,
            Html("<p class=\"error\">Revoked app password not found.</p>"),
        )
            .into_response(),
        Err(error) => {
            tracing::error!(%error, "failed to delete app password");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Html("<p class=\"error\">Could not delete the app password.</p>"),
            )
                .into_response()
        }
    }
}
