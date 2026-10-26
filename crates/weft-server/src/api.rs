//! JSON HTTP API for accounts, notes and admin (`docs/WALL.md` "HTTP API").

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Write};
use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::{FromRequest, Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::json;

use crate::auth::{
    self, AdminUser, ClientIp, CurrentUser, Session, check_password_rules, valid_username,
};
use crate::db::{
    AddFile, AdminUserRow, DbError, JoinOutcome, NOTE_COLORS, Note, NoteFilter, valid_file_id,
};
use crate::{AppState, RoomKey, valid_doc_id, valid_note_id};

/// `{ "error": "..." }` with a status code (and `Retry-After` for 429).
#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    message: String,
    retry_after: Option<u64>,
}

impl ApiError {
    pub fn new(status: StatusCode, message: impl Into<String>) -> Self {
        ApiError {
            status,
            message: message.into(),
            retry_after: None,
        }
    }
    pub fn bad_request(m: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, m)
    }
    pub fn unauthorized(m: impl Into<String>) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, m)
    }
    pub fn forbidden(m: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, m)
    }
    pub fn not_found(m: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, m)
    }
    pub fn conflict(m: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, m)
    }
    pub fn internal() -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "internal error")
    }
    pub fn db(e: DbError) -> Self {
        tracing::error!(error = %e, "database error");
        Self::internal()
    }
    pub fn too_many(retry_after: u64) -> Self {
        ApiError {
            retry_after: Some(retry_after),
            ..Self::new(
                StatusCode::TOO_MANY_REQUESTS,
                "too many failed attempts; try again later",
            )
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut resp = (self.status, Json(json!({ "error": self.message }))).into_response();
        if let Some(s) = self.retry_after {
            resp.headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from(s));
        }
        resp
    }
}

type ApiResult<T = Response> = Result<T, ApiError>;

/// `Json<T>` whose rejection is an [`ApiError`] (JSON body).
pub struct JsonBody<T>(pub T);

impl<S: Send + Sync, T: DeserializeOwned> FromRequest<S> for JsonBody<T> {
    type Rejection = ApiError;

    async fn from_request(req: Request, state: &S) -> Result<Self, ApiError> {
        Json::<T>::from_request(req, state)
            .await
            .map(|Json(v)| JsonBody(v))
            .map_err(|e| ApiError::bad_request(e.body_text()))
    }
}

fn with_cookie(mut resp: Response, cookie: HeaderValue) -> Response {
    resp.headers_mut().append(header::SET_COOKIE, cookie);
    resp
}

// ---- auth ----

pub async fn status(
    State(state): State<Arc<AppState>>,
    session: Result<CurrentUser, ApiError>,
) -> ApiResult {
    let users = state.db.user_count().map_err(ApiError::db)?;
    Ok(Json(json!({
        "setup_required": users == 0,
        "anonymous_docs": state.anonymous_docs,
        "user": session.ok().map(|CurrentUser(s)| s.user),
    }))
    .into_response())
}

#[derive(Deserialize)]
pub struct SetupBody {
    token: String,
    username: String,
    password: String,
}

pub async fn setup(
    State(state): State<Arc<AppState>>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    JsonBody(body): JsonBody<SetupBody>,
) -> ApiResult {
    state.throttle.check(ip, None).map_err(ApiError::too_many)?;
    let Some(expected) = state.bootstrap_token.as_deref() else {
        return Err(ApiError::forbidden(
            "setup is disabled: WEFT_BOOTSTRAP_TOKEN is not set",
        ));
    };
    if state.db.user_count().map_err(ApiError::db)? > 0 {
        return Err(ApiError::forbidden("setup has already been completed"));
    }
    if !auth::ct_eq(body.token.as_bytes(), expected.as_bytes()) {
        state.throttle.fail(ip, None);
        tracing::warn!(%ip, "setup with a bad bootstrap token");
        return Err(ApiError::forbidden("bad bootstrap token"));
    }
    if !valid_username(&body.username) {
        return Err(ApiError::bad_request(
            "username must be 3-32 characters: letters, digits, _ . -",
        ));
    }
    check_password_rules(&body.password)?;
    let hash = auth::hash_password(body.password).await?;
    let Some(user) = state
        .db
        .create_first_admin(&body.username, &hash)
        .map_err(ApiError::db)?
    else {
        return Err(ApiError::forbidden("setup has already been completed"));
    };
    tracing::info!(username = user.username, "first admin created");
    let cookie = auth::new_session(&state, user.id, &headers)?;
    Ok(with_cookie(
        Json(json!({ "user": user })).into_response(),
        cookie,
    ))
}

#[derive(Deserialize)]
pub struct LoginBody {
    username: String,
    password: String,
}

pub async fn login(
    State(state): State<Arc<AppState>>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    JsonBody(body): JsonBody<LoginBody>,
) -> ApiResult {
    let name_ok = valid_username(&body.username);
    let throttle_name = name_ok.then_some(body.username.as_str());
    state
        .throttle
        .attempt(ip, throttle_name)
        .map_err(ApiError::too_many)?;
    let creds = if name_ok && body.password.len() <= 4 * auth::PASSWORD_MAX {
        state.db.credentials(&body.username).map_err(ApiError::db)?
    } else {
        None
    };
    let hash = creds.as_ref().map(|c| c.password_hash.clone());
    let password = body.password.chars().take(4 * auth::PASSWORD_MAX).collect();
    if !auth::verify_password(password, hash).await? {
        tracing::info!(%ip, "failed login");
        return Err(ApiError::unauthorized("invalid username or password"));
    }
    state.throttle.forgive(ip, throttle_name);
    let creds = creds.expect("verified against a real hash");
    if creds.disabled {
        return Err(ApiError::unauthorized("this account is disabled"));
    }
    let cookie = auth::new_session(&state, creds.user.id, &headers)?;
    Ok(with_cookie(
        Json(json!({ "user": creds.user })).into_response(),
        cookie,
    ))
}

pub async fn logout(
    State(state): State<Arc<AppState>>,
    session: Result<CurrentUser, ApiError>,
) -> ApiResult {
    if let Ok(CurrentUser(s)) = session {
        state
            .db
            .delete_session(&s.token_hash)
            .map_err(ApiError::db)?;
        state.kill_sockets(|r| r.session == s.token_hash);
    }
    Ok(with_cookie(
        StatusCode::NO_CONTENT.into_response(),
        auth::clear_cookie(),
    ))
}

const BAD_INVITE: &str = "That invite key isn't valid";

#[derive(Deserialize)]
pub struct JoinBody {
    key: String,
    username: String,
    password: String,
}

/// `POST /api/auth/join`: creates a regular account with an invite key and signs it in.
/// Bad keys count against the same per-IP throttle as failed logins.
pub async fn join(
    State(state): State<Arc<AppState>>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    JsonBody(body): JsonBody<JoinBody>,
) -> ApiResult {
    state
        .throttle
        .attempt(ip, None)
        .map_err(ApiError::too_many)?;
    let key_hash = auth::sha256(body.key.trim().as_bytes());
    if !state.db.invite_exists(&key_hash).map_err(ApiError::db)? {
        tracing::info!(%ip, "join with a bad invite key");
        return Err(ApiError::forbidden(BAD_INVITE));
    }
    state.throttle.forgive(ip, None);
    if !valid_username(&body.username) {
        return Err(ApiError::bad_request(
            "username must be 3-32 characters: letters, digits, _ . -",
        ));
    }
    check_password_rules(&body.password)?;
    let hash = auth::hash_password(body.password).await?;
    let user = match state
        .db
        .join_with_invite(&key_hash, &body.username, &hash)
        .map_err(ApiError::db)?
    {
        JoinOutcome::Created(user) => user,
        // Revoked while we were hashing.
        JoinOutcome::BadKey => return Err(ApiError::forbidden(BAD_INVITE)),
        JoinOutcome::UsernameTaken => return Err(ApiError::conflict("username already taken")),
    };
    tracing::info!(username = user.username, "user joined with an invite key");
    let cookie = auth::new_session(&state, user.id, &headers)?;
    Ok(with_cookie(
        (StatusCode::CREATED, Json(json!({ "user": user }))).into_response(),
        cookie,
    ))
}

#[derive(Deserialize)]
pub struct PasswordBody {
    current: String,
    new: String,
}

pub async fn change_password(
    State(state): State<Arc<AppState>>,
    ClientIp(ip): ClientIp,
    CurrentUser(s): CurrentUser,
    JsonBody(body): JsonBody<PasswordBody>,
) -> ApiResult {
    let name = Some(s.user.username.as_str());
    state
        .throttle
        .attempt(ip, name)
        .map_err(ApiError::too_many)?;
    let hash = state.db.password_hash(s.user.id).map_err(ApiError::db)?;
    if !auth::verify_password(body.current, hash).await? {
        return Err(ApiError::forbidden("current password is incorrect"));
    }
    state.throttle.forgive(ip, name);
    check_password_rules(&body.new)?;
    let hash = auth::hash_password(body.new).await?;
    state
        .db
        .set_password(s.user.id, &hash)
        .map_err(ApiError::db)?;
    revoke_sessions(&state, s.user.id, Some(&s))?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// Deletes a user's sessions (except `keep`) and closes their sockets on those sessions.
fn revoke_sessions(state: &AppState, user_id: i64, keep: Option<&Session>) -> ApiResult<()> {
    let keep = keep.map(|s| s.token_hash);
    state
        .db
        .delete_user_sessions(user_id, keep.as_ref())
        .map_err(ApiError::db)?;
    state.kill_sockets(|r| r.user_id == user_id && Some(r.session) != keep);
    Ok(())
}

// ---- notes ----

pub async fn list_notes(
    State(state): State<Arc<AppState>>,
    CurrentUser(s): CurrentUser,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult {
    let filter = match q.get("filter").map(String::as_str) {
        None | Some("") | Some("all") => NoteFilter::All,
        Some("pinned") => NoteFilter::Pinned,
        Some("archived") => NoteFilter::Archived,
        Some(_) => {
            return Err(ApiError::bad_request(
                "filter must be all, pinned or archived",
            ));
        }
    };
    let notes = state
        .db
        .list_notes(s.user.id, filter, q.get("q").map(String::as_str))
        .map_err(ApiError::db)?;
    Ok(Json(notes).into_response())
}

#[derive(Deserialize)]
pub struct CreateNoteBody {
    id: String,
    text: Option<String>,
    from_doc: Option<String>,
}

pub async fn create_note(
    State(state): State<Arc<AppState>>,
    CurrentUser(s): CurrentUser,
    JsonBody(body): JsonBody<CreateNoteBody>,
) -> ApiResult {
    if !valid_note_id(&body.id) {
        return Err(ApiError::bad_request("invalid note id"));
    }
    let text = match (body.text, body.from_doc) {
        (Some(_), Some(_)) => return Err(ApiError::bad_request("give text or from_doc, not both")),
        (Some(t), None) => t,
        (None, Some(doc)) => {
            if !state.anonymous_docs || !valid_doc_id(&doc) {
                return Err(ApiError::not_found("no such doc"));
            }
            match state.current_text(&RoomKey::Doc(doc)) {
                Ok(Some(t)) => t,
                Ok(None) => return Err(ApiError::not_found("no such doc")),
                Err(e) => {
                    tracing::error!(error = %e, "reading doc for from_doc failed");
                    return Err(ApiError::internal());
                }
            }
        }
        (None, None) => String::new(),
    };
    if text.len() as u64 > state.limits.max_doc_bytes / 2 {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "note text is too large",
        ));
    }
    if !state
        .db
        .insert_note(&body.id, s.user.id)
        .map_err(ApiError::db)?
    {
        return Err(ApiError::conflict("note id already taken"));
    }
    if let Err(e) = state.seed_note(&body.id, &text) {
        tracing::error!(note = body.id, error = %e, "seeding note log failed");
        let _ = state.db.delete_note(&body.id, s.user.id);
        return Err(ApiError::internal());
    }
    state.refresh_note_meta(&body.id, &text);
    let note = get_note(&state, &body.id, s.user.id)?;
    Ok((StatusCode::CREATED, Json(note)).into_response())
}

fn get_note(state: &AppState, id: &str, owner: i64) -> ApiResult<Note> {
    if !valid_note_id(id) {
        return Err(ApiError::not_found("no such note"));
    }
    state
        .db
        .note(id, owner)
        .map_err(ApiError::db)?
        .ok_or_else(|| ApiError::not_found("no such note"))
}

#[derive(Deserialize)]
pub struct PatchNoteBody {
    pinned: Option<bool>,
    color: Option<String>,
    archived: Option<bool>,
}

pub async fn patch_note(
    State(state): State<Arc<AppState>>,
    CurrentUser(s): CurrentUser,
    Path(id): Path<String>,
    JsonBody(body): JsonBody<PatchNoteBody>,
) -> ApiResult {
    get_note(&state, &id, s.user.id)?;
    if let Some(c) = &body.color
        && !NOTE_COLORS.contains(&c.as_str())
    {
        return Err(ApiError::bad_request("unknown color"));
    }
    state
        .db
        .patch_note(
            &id,
            s.user.id,
            body.pinned,
            body.color.as_deref(),
            body.archived,
        )
        .map_err(ApiError::db)?;
    Ok(Json(get_note(&state, &id, s.user.id)?).into_response())
}

pub async fn delete_note(
    State(state): State<Arc<AppState>>,
    CurrentUser(s): CurrentUser,
    Path(id): Path<String>,
) -> ApiResult {
    get_note(&state, &id, s.user.id)?;
    if !state.db.delete_note(&id, s.user.id).map_err(ApiError::db)? {
        return Err(ApiError::not_found("no such note"));
    }
    state.drop_note_content(&id);
    Ok(StatusCode::NO_CONTENT.into_response())
}

pub async fn export_note(
    State(state): State<Arc<AppState>>,
    CurrentUser(s): CurrentUser,
    Path(id): Path<String>,
) -> ApiResult {
    get_note(&state, &id, s.user.id)?;
    let text = state
        .current_text(&RoomKey::Note(id))
        .map_err(|e| {
            tracing::error!(error = %e, "note export failed");
            ApiError::internal()
        })?
        .unwrap_or_default();
    Ok((
        [(header::CONTENT_TYPE, "text/markdown; charset=utf-8")],
        text,
    )
        .into_response())
}

// ---- admin ----

fn valid_role(r: &str) -> bool {
    r == "admin" || r == "user"
}

fn admin_user(state: &AppState, id: i64) -> ApiResult<AdminUserRow> {
    state
        .db
        .admin_user(id)
        .map_err(ApiError::db)?
        .ok_or_else(|| ApiError::not_found("no such user"))
}

pub async fn admin_list(State(state): State<Arc<AppState>>, _: AdminUser) -> ApiResult {
    Ok(Json(state.db.list_users().map_err(ApiError::db)?).into_response())
}

#[derive(Deserialize)]
pub struct AdminCreateBody {
    username: String,
    password: String,
    role: String,
}

pub async fn admin_create(
    State(state): State<Arc<AppState>>,
    AdminUser(admin): AdminUser,
    JsonBody(body): JsonBody<AdminCreateBody>,
) -> ApiResult {
    if !valid_username(&body.username) {
        return Err(ApiError::bad_request(
            "username must be 3-32 characters: letters, digits, _ . -",
        ));
    }
    if !valid_role(&body.role) {
        return Err(ApiError::bad_request("role must be admin or user"));
    }
    check_password_rules(&body.password)?;
    let hash = auth::hash_password(body.password).await?;
    let Some(id) = state
        .db
        .create_user(&body.username, &hash, &body.role)
        .map_err(ApiError::db)?
    else {
        return Err(ApiError::conflict("username already taken"));
    };
    tracing::info!(
        by = admin.user.username,
        username = body.username,
        "user created"
    );
    Ok((StatusCode::CREATED, Json(admin_user(&state, id)?)).into_response())
}

#[derive(Deserialize)]
pub struct AdminPatchBody {
    password: Option<String>,
    role: Option<String>,
    disabled: Option<bool>,
}

pub async fn admin_patch(
    State(state): State<Arc<AppState>>,
    AdminUser(admin): AdminUser,
    Path(id): Path<i64>,
    JsonBody(body): JsonBody<AdminPatchBody>,
) -> ApiResult {
    let target = admin_user(&state, id)?;
    if let Some(r) = &body.role
        && !valid_role(r)
    {
        return Err(ApiError::bad_request("role must be admin or user"));
    }
    if let Some(p) = &body.password {
        check_password_rules(p)?;
    }
    let removes_admin = body.role.as_deref() == Some("user") || body.disabled == Some(true);
    if target.role == "admin"
        && !target.disabled
        && removes_admin
        && state.db.other_active_admins(id).map_err(ApiError::db)? == 0
    {
        return Err(ApiError::forbidden(
            "can't demote or disable the last admin",
        ));
    }
    let keep = (id == admin.user.id).then_some(&admin);
    if let Some(p) = body.password {
        let hash = auth::hash_password(p).await?;
        state.db.set_password(id, &hash).map_err(ApiError::db)?;
        revoke_sessions(&state, id, keep)?;
    }
    state
        .db
        .update_user(id, body.role.as_deref(), body.disabled)
        .map_err(ApiError::db)?;
    if body.disabled == Some(true) {
        revoke_sessions(&state, id, None)?;
    }
    Ok(Json(admin_user(&state, id)?).into_response())
}

pub async fn admin_delete(
    State(state): State<Arc<AppState>>,
    AdminUser(admin): AdminUser,
    Path(id): Path<i64>,
) -> ApiResult {
    if id == admin.user.id {
        return Err(ApiError::forbidden("you can't delete yourself"));
    }
    let target = admin_user(&state, id)?;
    if target.role == "admin"
        && !target.disabled
        && state.db.other_active_admins(id).map_err(ApiError::db)? == 0
    {
        return Err(ApiError::forbidden("can't delete the last admin"));
    }
    let notes = {
        // Under the files lock, so no upload can start referencing a blob we're removing.
        let _files = state.files_lock.lock().unwrap_or_else(|e| e.into_inner());
        let (notes, orphans) = state.db.delete_user(id).map_err(ApiError::db)?;
        for hash in &orphans {
            if let Err(e) = std::fs::remove_file(state.files_dir.join(hash))
                && e.kind() != io::ErrorKind::NotFound
            {
                tracing::error!(hash, error = %e, "deleting file blob failed");
            }
        }
        notes
    };
    state.kill_sockets(|r| r.user_id == id);
    for note in &notes {
        state.drop_note_content(note);
    }
    tracing::info!(
        by = admin.user.username,
        username = target.username,
        notes = notes.len(),
        "user deleted"
    );
    Ok(StatusCode::NO_CONTENT.into_response())
}

// ---- invites ----

pub async fn list_invites(State(state): State<Arc<AppState>>, _: AdminUser) -> ApiResult {
    Ok(Json(state.db.list_invites().map_err(ApiError::db)?).into_response())
}

#[derive(Deserialize)]
pub struct CreateInviteBody {
    #[serde(default)]
    label: Option<String>,
}

pub async fn create_invite(
    State(state): State<Arc<AppState>>,
    AdminUser(admin): AdminUser,
    JsonBody(body): JsonBody<CreateInviteBody>,
) -> ApiResult {
    let label = body.label.unwrap_or_default().trim().to_string();
    if label.chars().count() > 100 || label.chars().any(char::is_control) {
        return Err(ApiError::bad_request(
            "label must be at most 100 characters, on one line",
        ));
    }
    let key = auth::new_invite_key();
    let invite = state
        .db
        .create_invite(&auth::sha256(key.as_bytes()), &label, admin.user.id)
        .map_err(ApiError::db)?;
    tracing::info!(by = admin.user.username, id = invite.id, "invite created");
    Ok((
        StatusCode::CREATED,
        Json(json!({ "invite": invite, "key": key })),
    )
        .into_response())
}

pub async fn delete_invite(
    State(state): State<Arc<AppState>>,
    AdminUser(admin): AdminUser,
    Path(id): Path<i64>,
) -> ApiResult {
    if !state.db.delete_invite(id).map_err(ApiError::db)? {
        return Err(ApiError::not_found("no such invite"));
    }
    tracing::info!(by = admin.user.username, id, "invite revoked");
    Ok(StatusCode::NO_CONTENT.into_response())
}

// ---- files ----

/// The image type from the magic bytes (only the four types we serve).
fn sniff_image(b: &[u8]) -> Option<&'static str> {
    if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if b.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if b.len() >= 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

/// Writes `files/<hash>` atomically: temp file, fsync, rename, fsync the directory.
fn write_blob(state: &AppState, hash: &str, bytes: &[u8]) -> io::Result<()> {
    let tmp = state.files_dir.join(format!(".{hash}.tmp"));
    {
        let mut f = File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, state.files_dir.join(hash))?;
    if let Ok(d) = File::open(&state.files_dir) {
        let _ = d.sync_all();
    }
    Ok(())
}

/// Stores the blob (if new) and records it for `owner`, under the files lock.
fn store_file(
    state: &AppState,
    owner: i64,
    hash: &str,
    mime: &str,
    bytes: &[u8],
) -> ApiResult<AddFile> {
    let _files = state.files_lock.lock().unwrap_or_else(|e| e.into_inner());
    let path = state.files_dir.join(hash);
    let fresh = !path.exists();
    if fresh {
        write_blob(state, hash, bytes).map_err(|e| {
            tracing::error!(hash, error = %e, "writing file blob failed");
            ApiError::internal()
        })?;
    }
    let res = state
        .db
        .add_file(
            owner,
            hash,
            mime,
            bytes.len() as i64,
            state.limits.max_user_files_bytes,
        )
        .map_err(ApiError::db);
    if fresh && !matches!(res, Ok(AddFile::Added)) {
        let _ = std::fs::remove_file(&path);
    }
    res
}

/// `POST /api/files`: raw image bytes (the middleware checked `Origin` and `Content-Type`).
pub async fn upload_file(
    State(state): State<Arc<AppState>>,
    CurrentUser(s): CurrentUser,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult {
    let max = state.limits.max_file_bytes;
    let body = body.map_err(|e| {
        if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
            ApiError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                format!("images can be at most {}", crate::human_bytes(max)),
            )
        } else {
            ApiError::bad_request(e.body_text())
        }
    })?;
    let Some(mime) = sniff_image(&body) else {
        return Err(ApiError::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "only PNG, JPEG, WebP and GIF images are supported",
        ));
    };
    let hash = auth::hex(&auth::sha256(&body));
    let size = body.len();
    let owner = s.user.id;
    let (st, h) = (state.clone(), hash.clone());
    let res = tokio::task::spawn_blocking(move || store_file(&st, owner, &h, mime, &body))
        .await
        .map_err(|_| ApiError::internal())??;
    if matches!(res, AddFile::QuotaExceeded) {
        return Err(ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, "Storage full"));
    }
    if matches!(res, AddFile::Added) {
        tracing::info!(user = owner, hash, size, mime, "file uploaded");
    }
    Ok((
        StatusCode::CREATED,
        Json(
            json!({ "id": hash, "url": format!("/api/files/{hash}"), "type": mime, "size": size }),
        ),
    )
        .into_response())
}

/// `GET /api/files/:id`: owner only (`404` for anyone else).
pub async fn get_file(
    State(state): State<Arc<AppState>>,
    CurrentUser(s): CurrentUser,
    Path(id): Path<String>,
) -> ApiResult {
    let not_found = || ApiError::not_found("no such file");
    if !valid_file_id(&id) {
        return Err(not_found());
    }
    let mime = state
        .db
        .file_mime(s.user.id, &id)
        .map_err(ApiError::db)?
        .ok_or_else(not_found)?;
    let bytes = match tokio::fs::read(state.files_dir.join(&id)).await {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            tracing::error!(hash = id, "file row without a blob");
            return Err(not_found());
        }
        Err(e) => {
            tracing::error!(hash = id, error = %e, "reading file blob failed");
            return Err(ApiError::internal());
        }
    };
    Ok((
        [
            (header::CONTENT_TYPE, mime),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".into()),
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; sandbox".into(),
            ),
            (
                header::CACHE_CONTROL,
                "private, max-age=31536000, immutable".into(),
            ),
        ],
        bytes,
    )
        .into_response())
}
