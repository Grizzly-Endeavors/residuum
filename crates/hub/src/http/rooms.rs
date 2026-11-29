//! `/api/hub/rooms/*`: HTTP handlers for multi-agent meeting rooms (`#860`).
//!
//! The seats are local hub agents plus sibling-hub and external A2A agents
//! (Meeting Rooms PR 3). Every path segment a client supplies is
//! validated before it reaches the store, and attachment bytes are both
//! written and read through [`residuum_rooms::RoomStore`], so the handler
//! never joins a client-controlled string onto a filesystem path.

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::rejection::{BytesRejection, JsonRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
use serde::Deserialize;

use super::error::json_error;
use crate::file_server::mark_agent_file;
use crate::uploads::{StagedUpload, UploadError, UploadStore};
use residuum_bus::attachment::detect_mime_type;
use residuum_rooms::{
    CaptureRoomNotesMode, CaptureRoomNotesRequest, CreateRoomRequest, MarkRoomReadRequest,
    PatchRoomRequest, PostRoomMessageRequest, RoomAttachment, RoomMessage, RoomService,
    RoomServiceError, RoomStatus, RoomStoreError, validate_room_id,
};

/// Shared state for `/api/hub/rooms/*` routes.
#[derive(Clone)]
pub(super) struct RoomsHttpState {
    pub rooms: Arc<RoomService>,
    pub uploads: UploadStore,
}

/// Mount all `/api/hub/rooms*` routes onto the hub router.
pub(super) fn routes(state: RoomsHttpState) -> Router {
    Router::new()
        .route("/api/hub/rooms", get(list_rooms).post(create_room))
        .route("/api/hub/rooms/candidates", get(list_candidates))
        .route(
            "/api/hub/rooms/{id}",
            get(get_room).patch(patch_room).delete(delete_room),
        )
        .route("/api/hub/rooms/{id}/read", post(mark_read))
        .route("/api/hub/rooms/{id}/messages", post(post_message))
        .route("/api/hub/rooms/{id}/continue", post(continue_window))
        .route("/api/hub/rooms/{id}/stop", post(stop_room))
        .route("/api/hub/rooms/{id}/archive", post(archive_room))
        .route("/api/hub/rooms/{id}/capture-notes", post(capture_notes))
        .route("/api/hub/rooms/{id}/reopen", post(reopen_room))
        .route(
            "/api/hub/rooms/{id}/attachments/{att_id}",
            get(get_attachment),
        )
        .with_state(state)
}

#[derive(Deserialize)]
struct GetRoomQuery {
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    before_seq: Option<u64>,
}

struct HttpRefusal(StatusCode, String);

impl IntoResponse for HttpRefusal {
    fn into_response(self) -> Response {
        json_error(self.0, self.1)
    }
}

fn parse_json_body<T>(res: Result<Json<T>, JsonRejection>) -> Result<T, HttpRefusal> {
    res.map(|Json(body)| body).map_err(|rejection| {
        HttpRefusal(
            StatusCode::BAD_REQUEST,
            format!("invalid request body: {}", rejection.body_text()),
        )
    })
}

fn room_error_response(err: &RoomServiceError) -> Response {
    let message = err.to_string();
    match err {
        RoomServiceError::Validation(_)
        | RoomServiceError::BadRequest(_)
        | RoomServiceError::Store(RoomStoreError::InvalidRoomId(_)) => {
            json_error(StatusCode::BAD_REQUEST, message)
        }
        RoomServiceError::NotFound(_) | RoomServiceError::Store(RoomStoreError::NotFound(_)) => {
            json_error(StatusCode::NOT_FOUND, message)
        }
        RoomServiceError::Conflict(_) => json_error(StatusCode::CONFLICT, message),
        RoomServiceError::AccessDenied(_) => json_error(StatusCode::FORBIDDEN, message),
        RoomServiceError::Store(_) | RoomServiceError::Internal(_) => {
            tracing::error!(error = %message, "meeting room request failed");
            json_error(StatusCode::INTERNAL_SERVER_ERROR, message)
        }
    }
}

/// `GET /api/hub/rooms`
async fn list_rooms(State(state): State<RoomsHttpState>) -> Response {
    Json(state.rooms.list_rooms().await).into_response()
}

/// `GET /api/hub/rooms/candidates`. Refetches any remote agent card older
/// than the driver's freshness limit before answering, so the list a client
/// builds a roster from is current (bounded by the card-fetch timeout).
async fn list_candidates(State(state): State<RoomsHttpState>) -> Response {
    Json(state.rooms.list_candidates().await).into_response()
}

/// `POST /api/hub/rooms`
async fn create_room(
    State(state): State<RoomsHttpState>,
    body: Result<Json<CreateRoomRequest>, JsonRejection>,
) -> Response {
    let req = match parse_json_body(body) {
        Ok(req) => req,
        Err(refusal) => return refusal.into_response(),
    };
    match state.rooms.create_room(req).await {
        Ok(detail) => (StatusCode::CREATED, Json(detail)).into_response(),
        Err(err) => room_error_response(&err),
    }
}

/// `GET /api/hub/rooms/{id}`
async fn get_room(
    State(state): State<RoomsHttpState>,
    Path(id): Path<String>,
    query: Result<Query<GetRoomQuery>, QueryRejection>,
) -> Response {
    let Query(params) = match query {
        Ok(q) => q,
        Err(rejection) => return json_error(StatusCode::BAD_REQUEST, rejection.body_text()),
    };
    let limit = match params.limit {
        Some(0) => return json_error(StatusCode::BAD_REQUEST, "limit must be at least 1"),
        Some(n) => n.min(200),
        None => 200,
    };
    match state.rooms.get_room(&id, limit, params.before_seq).await {
        Ok(detail) => Json(detail).into_response(),
        Err(err) => room_error_response(&err),
    }
}

/// `PATCH /api/hub/rooms/{id}`
async fn patch_room(
    State(state): State<RoomsHttpState>,
    Path(id): Path<String>,
    body: Result<Json<PatchRoomRequest>, JsonRejection>,
) -> Response {
    let req = match parse_json_body(body) {
        Ok(req) => req,
        Err(refusal) => return refusal.into_response(),
    };
    match state.rooms.patch_room(&id, req).await {
        Ok(detail) => Json(detail).into_response(),
        Err(err) => room_error_response(&err),
    }
}

/// `POST /api/hub/rooms/{id}/read`
async fn mark_read(
    State(state): State<RoomsHttpState>,
    Path(id): Path<String>,
    body: Result<Json<MarkRoomReadRequest>, JsonRejection>,
) -> Response {
    let req = match parse_json_body(body) {
        Ok(req) => req,
        Err(refusal) => return refusal.into_response(),
    };
    match state.rooms.mark_read(&id, req.seq).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(err) => room_error_response(&err),
    }
}

async fn resolve_staged_uploads(
    uploads: &UploadStore,
    ids: &[String],
) -> Result<Vec<StagedUpload>, HttpRefusal> {
    let mut seen = BTreeSet::new();
    let mut resolved = Vec::new();
    for id in ids {
        if !seen.insert(id.as_str()) {
            continue;
        }
        match uploads.resolve(id).await {
            Ok(staged) => resolved.push(staged),
            Err(UploadError::InvalidId(_) | UploadError::NotFound(_)) => {
                return Err(HttpRefusal(
                    StatusCode::BAD_REQUEST,
                    format!("upload '{id}' is not available; attach the file again"),
                ));
            }
            Err(err) => {
                tracing::error!(upload = %id, error = %err, "failed to read staged upload for room message");
                return Err(HttpRefusal(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "failed to read an attached file".to_owned(),
                ));
            }
        }
    }
    Ok(resolved)
}

/// Save each staged upload into the room through [`residuum_rooms::RoomStore::write_attachment`],
/// which sanitizes the id and filename the same way seat attachments are, so
/// `GET .../attachments/{att_id}` can resolve either through `attachment_path`.
async fn save_room_attachments(
    state: &RoomsHttpState,
    room_id: &str,
    staged: &[StagedUpload],
) -> Result<Vec<RoomAttachment>, HttpRefusal> {
    let store = state.rooms.store();
    let mut saved = Vec::with_capacity(staged.len());
    for upload in staged {
        let bytes = match tokio::fs::read(&upload.path).await {
            Ok(bytes) => bytes,
            Err(err) => {
                remove_room_attachments(state, room_id, &saved).await;
                tracing::error!(path = %upload.path.display(), error = %err, "failed to read staged upload for room message");
                return Err(internal_refusal("failed to save attached file"));
            }
        };
        match store
            .write_attachment(
                room_id,
                &upload.id,
                &upload.filename,
                &upload.content_type,
                &bytes,
            )
            .await
        {
            Ok(mut att) => {
                // The route serves an attachment by id alone.
                att.url = format!("/api/hub/rooms/{room_id}/attachments/{}", att.id);
                saved.push(att);
            }
            Err(err) => {
                remove_room_attachments(state, room_id, &saved).await;
                tracing::error!(room = room_id, upload = %upload.id, error = %err, "failed to save a room attachment");
                return Err(match err {
                    RoomStoreError::InvalidRoomId(_)
                    | RoomStoreError::NotFound(_)
                    | RoomStoreError::Write(_) => {
                        HttpRefusal(StatusCode::BAD_REQUEST, err.to_string())
                    }
                    RoomStoreError::AlreadyExists(_)
                    | RoomStoreError::Io(_)
                    | RoomStoreError::Json(_) => internal_refusal("failed to save attached file"),
                });
            }
        }
    }
    Ok(saved)
}

fn internal_refusal(message: &'static str) -> HttpRefusal {
    HttpRefusal(StatusCode::INTERNAL_SERVER_ERROR, message.to_owned())
}

/// Best-effort removal of attachments an aborted post already saved.
async fn remove_room_attachments(
    state: &RoomsHttpState,
    room_id: &str,
    attachments: &[RoomAttachment],
) {
    let root = state
        .rooms
        .store()
        .rooms_root()
        .join(room_id)
        .join("attachments");
    for att in attachments {
        if let Err(err) = tokio::fs::remove_dir_all(root.join(&att.id)).await
            && err.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(path = %att.id, error = %err, "failed to remove an unsaved room attachment");
        }
    }
}

async fn consume_uploads(uploads: &UploadStore, staged: &[StagedUpload]) {
    for upload in staged {
        if let Err(err) = uploads.remove(&upload.id).await {
            tracing::warn!(
                upload = %upload.id,
                error = %err,
                "failed to remove consumed staged upload after room message"
            );
        }
    }
}

/// `POST /api/hub/rooms/{id}/messages`
///
/// Returns `202 Accepted` with the owner's stored message. Speaker routing
/// happens asynchronously; a post is refused with `409` only when the room is
/// archived, never because a seat is mid-turn (Decision 3).
async fn post_message(
    State(state): State<RoomsHttpState>,
    Path(id): Path<String>,
    body: Result<Json<PostRoomMessageRequest>, JsonRejection>,
) -> Response {
    if let Err(err) = validate_room_id(&id) {
        return room_error_response(&err.into());
    }
    let req = match parse_json_body(body) {
        Ok(req) => req,
        Err(refusal) => return refusal.into_response(),
    };
    if req.content.trim().is_empty() && req.upload_ids.is_empty() {
        return json_error(
            StatusCode::BAD_REQUEST,
            "message content or attachments required",
        );
    }

    match state.rooms.store().get_record(&id).await {
        Ok(rec) if rec.status == RoomStatus::Archived => {
            return json_error(
                StatusCode::CONFLICT,
                "cannot post to an archived room; reopen it first",
            );
        }
        Ok(_) => {}
        Err(err) => return room_error_response(&err.into()),
    }

    let staged = match resolve_staged_uploads(&state.uploads, &req.upload_ids).await {
        Ok(s) => s,
        Err(refusal) => return refusal.into_response(),
    };
    let attachments = match save_room_attachments(&state, &id, &staged).await {
        Ok(a) => a,
        Err(refusal) => return refusal.into_response(),
    };

    match state
        .rooms
        .post_owner_message(&id, req.content, attachments.clone())
        .await
    {
        Ok(msg) => {
            consume_uploads(&state.uploads, &staged).await;
            (StatusCode::ACCEPTED, Json(msg)).into_response()
        }
        Err(err) => {
            remove_room_attachments(&state, &id, &attachments).await;
            room_error_response(&err)
        }
    }
}

/// `POST /api/hub/rooms/{id}/continue`
async fn continue_window(State(state): State<RoomsHttpState>, Path(id): Path<String>) -> Response {
    match state.rooms.continue_window(&id).await {
        Ok(detail) => (StatusCode::ACCEPTED, Json(detail)).into_response(),
        Err(err) => room_error_response(&err),
    }
}

/// `POST /api/hub/rooms/{id}/stop`
async fn stop_room(State(state): State<RoomsHttpState>, Path(id): Path<String>) -> Response {
    match state.rooms.stop_room(&id).await {
        Ok(detail) => Json(detail).into_response(),
        Err(err) => room_error_response(&err),
    }
}

/// `POST /api/hub/rooms/{id}/archive`
async fn archive_room(State(state): State<RoomsHttpState>, Path(id): Path<String>) -> Response {
    match state.rooms.archive_room(&id).await {
        Ok(detail) => Json(detail).into_response(),
        Err(err) => room_error_response(&err),
    }
}

/// `POST /api/hub/rooms/{id}/capture-notes`
///
/// Write minutes for everything said since the last capture and keep the room
/// open. The body is optional: an empty one is `{ "mode": "new" }`, and
/// any other `mode` or a body that isn't JSON is `400`. `409` on an archived
/// room or one with nothing new to capture.
async fn capture_notes(
    State(state): State<RoomsHttpState>,
    Path(id): Path<String>,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    let req = match parse_capture_notes_body(body) {
        Ok(req) => req,
        Err(refusal) => return refusal.into_response(),
    };
    match state.rooms.capture_notes(&id, req).await {
        Ok(detail) => Json(detail).into_response(),
        Err(err) => room_error_response(&err),
    }
}

/// The capture-notes request in `body`: the default when the body is empty
/// or blank, else the JSON `CaptureRoomNotesRequest`.
fn parse_capture_notes_body(
    body: Result<Bytes, BytesRejection>,
) -> Result<CaptureRoomNotesRequest, HttpRefusal> {
    let bytes = body.map_err(|rejection| {
        HttpRefusal(
            StatusCode::BAD_REQUEST,
            format!("could not read the request body: {}", rejection.body_text()),
        )
    })?;
    if std::str::from_utf8(&bytes).is_ok_and(|text| text.trim().is_empty()) {
        return Ok(CaptureRoomNotesRequest {
            mode: CaptureRoomNotesMode::New,
        });
    }
    serde_json::from_slice::<CaptureRoomNotesRequest>(&bytes).map_err(|err| {
        HttpRefusal(
            StatusCode::BAD_REQUEST,
            format!("invalid request body: {err}"),
        )
    })
}

/// `POST /api/hub/rooms/{id}/reopen`
async fn reopen_room(State(state): State<RoomsHttpState>, Path(id): Path<String>) -> Response {
    match state.rooms.reopen_room(&id).await {
        Ok(detail) => Json(detail).into_response(),
        Err(err) => room_error_response(&err),
    }
}

/// `DELETE /api/hub/rooms/{id}`
async fn delete_room(State(state): State<RoomsHttpState>, Path(id): Path<String>) -> Response {
    match state.rooms.delete_room(&id).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(err) => room_error_response(&err),
    }
}

/// Find the stored descriptor for attachment `att_id` on the room's
/// transcript. Only a descriptor the store itself wrote names a path, so a
/// crafted `att_id` can never address a file.
fn find_attachment(messages: &[RoomMessage], att_id: &str) -> Option<RoomAttachment> {
    messages
        .iter()
        .flat_map(|msg| msg.attachments.iter())
        .find(|att| att.id == att_id)
        .cloned()
}

/// `GET /api/hub/rooms/{id}/attachments/{att_id}`
async fn get_attachment(
    State(state): State<RoomsHttpState>,
    Path((id, att_id)): Path<(String, String)>,
) -> Response {
    if let Err(err) = validate_room_id(&id) {
        return room_error_response(&err.into());
    }
    let store = state.rooms.store();
    let messages = match store.read_messages_after(&id, 0).await {
        Ok(messages) => messages,
        Err(err) => return room_error_response(&err.into()),
    };
    let Some(att) = find_attachment(&messages, &att_id) else {
        return json_error(StatusCode::NOT_FOUND, "attachment not found");
    };
    let Some(file_path) = store.attachment_path(&id, &att).await else {
        return json_error(StatusCode::NOT_FOUND, "attachment not found");
    };
    let bytes = match tokio::fs::read(&file_path).await {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return json_error(StatusCode::NOT_FOUND, "attachment not found");
        }
        Err(err) => {
            tracing::error!(path = %file_path.display(), error = %err, "failed to read room attachment bytes");
            return json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "failed to read attachment",
            );
        }
    };
    serve_attachment(&att, &file_path, bytes)
}

fn serve_attachment(att: &RoomAttachment, file_path: &std::path::Path, bytes: Vec<u8>) -> Response {
    let mime = detect_mime_type(file_path);
    let mut headers = HeaderMap::new();
    if let Ok(val) = HeaderValue::from_str(&mime) {
        headers.insert(header::CONTENT_TYPE, val);
    }
    let sanitized_name = att.filename.replace('"', "_");
    if let Ok(disp) = HeaderValue::from_str(&format!("inline; filename=\"{sanitized_name}\"")) {
        headers.insert(header::CONTENT_DISPOSITION, disp);
    }
    mark_agent_file(&mut headers, &mime);
    (StatusCode::OK, headers, Body::from(bytes)).into_response()
}
