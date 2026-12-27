//! Handlers and routes of the version 2 files requests.
use super::{
    Choice, Connection, Decision, Draft, Encoding, FileFailure, Manager, MoveChoice, Newline, Op,
    PlannedEntry, Protocol, Reply, Seen, TransferSpec, text,
};
use crate::{App, error, ssh::SshError, streams};
use axum::{
    Json, Router,
    body::{Body, BodyDataStream, Bytes},
    extract::{DefaultBodyLimit, Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{post, put},
};
use futures_util::{StreamExt, stream};
use rs_termix_core::Endpoint;
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::HashMap,
    io,
    pin::Pin,
    task::{Context, Poll, ready},
};
use tokio::io::{AsyncRead, ReadBuf};
use zeroize::Zeroizing;

const DISABLED: &str = "File access requires --enable-terminal";

pub(super) fn routes() -> Router<App> {
    // 50,000 entries of an upload plan.
    let limit = || DefaultBodyLimit::max(16 * 1024 * 1024);
    Router::new()
        .route("/api/files/v2", post(call).layer(limit()))
        .route("/api/files/transfers", post(create).layer(limit()))
        .route("/api/files/transfers/{id}", post(act).layer(limit()))
        // The planned size is the limit, and the body is never held.
        .route(
            "/api/files/transfers/{id}/{index}",
            put(receive).layer(DefaultBodyLimit::disable()),
        )
        .route("/api/files/stream", post(watch).layer(limit()))
}

fn failed(failure: &FileFailure) -> Response {
    refused(failure, None)
}

/// Refusals that the user answers for the way the host is reached.
fn asks(failure: &FileFailure) -> bool {
    matches!(
        failure,
        FileFailure::PasswordRequired
            | FileFailure::PlainUnconfirmed
            | FileFailure::CertificateUntrusted(_)
            | FileFailure::CertificateChanged { .. }
            | FileFailure::LoginRejected
            | FileFailure::EncryptionUnavailable
    )
}

/// `endpoint` is what is stored, so that a page does not have to guess it.
fn refused(failure: &FileFailure, endpoint: Option<Connection>) -> Response {
    let status = match failure {
        FileFailure::Ssh(SshError::HostChanged)
        | FileFailure::Queued
        | FileFailure::Closed
        | FileFailure::Exists
        | FileFailure::FileChanged
        | FileFailure::ReviewExpired => StatusCode::CONFLICT,
        FileFailure::NotFound => StatusCode::NOT_FOUND,
        _ => StatusCode::BAD_REQUEST,
    };
    match failure {
        FileFailure::Ssh(cause) => crate::ssh::http::failure(status, cause),
        _ => {
            let mut body = json!({"error": failure.to_string(), "code": failure.code()});
            match failure {
                FileFailure::CertificateUntrusted(certificate) => {
                    body["certificate"] = json!(certificate);
                }
                FileFailure::CertificateChanged { offered, stored } => {
                    body["certificate"] = json!({"sha256": offered, "stored": stored});
                }
                _ => {}
            }
            if let Some(endpoint) = endpoint {
                body["endpoint"] = json!(endpoint);
            }
            (status, Json(body)).into_response()
        }
    }
}

#[derive(Deserialize)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum Operation {
    Open {
        path: Option<String>,
    },
    List {
        path: String,
        cursor: Option<String>,
    },
    Stat {
        path: String,
    },
    Mkdir {
        path: String,
    },
    Create {
        path: String,
    },
    Rename {
        from: String,
        to: String,
        replace: Option<Seen>,
    },
    Move {
        paths: Vec<String>,
        folder: String,
        #[serde(default)]
        decisions: HashMap<String, MoveChoice>,
    },
    Chmod {
        paths: Vec<String>,
        mode: u32,
    },
    ReadText {
        path: String,
    },
    SaveText {
        path: String,
        text: String,
        revision: String,
        newline: Newline,
        encoding: Encoding,
    },
    Endpoint {
        protocol: Protocol,
        port: Option<u16>,
        username: Option<String>,
        password: Option<String>,
        accept_plain: Option<bool>,
    },
    TrustCertificate {
        sha256: String,
    },
    ForgetCertificate {
        sha256: String,
    },
}
impl From<Operation> for Op {
    fn from(operation: Operation) -> Self {
        let limit = text::WEB_LIMIT;
        match operation {
            Operation::Open { path } => Self::Open { path },
            Operation::List { path, cursor } => Self::List { path, cursor },
            Operation::Stat { path } => Self::Stat { path },
            Operation::Mkdir { path } => Self::Mkdir { path },
            Operation::Create { path } => Self::Create { path },
            Operation::Rename { from, to, replace } => Self::Rename { from, to, replace },
            Operation::Move {
                paths,
                folder,
                decisions,
            } => Self::Move {
                paths,
                folder,
                decisions,
            },
            Operation::Chmod { paths, mode } => Self::Chmod { paths, mode },
            Operation::ReadText { path } => Self::ReadText { path, limit },
            Operation::SaveText {
                path,
                text,
                revision,
                newline,
                encoding,
            } => Self::SaveText {
                draft: Draft {
                    path,
                    text,
                    revision,
                    newline,
                    encoding,
                },
                limit,
            },
            Operation::Endpoint {
                protocol,
                port,
                username,
                password,
                accept_plain,
            } => Self::Endpoint {
                protocol,
                port,
                username,
                password: password.map(Zeroizing::new),
                accept_plain,
            },
            Operation::TrustCertificate { sha256 } => Self::TrustCertificate { sha256 },
            Operation::ForgetCertificate { sha256 } => Self::ForgetCertificate { sha256 },
        }
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Call {
    target: Endpoint,
    op: Operation,
}

async fn call(State(app): State<App>, Json(request): Json<Call>) -> Response {
    if !app.terminal.enabled() {
        return error(StatusCode::FORBIDDEN, DISABLED);
    }
    match app.files.call(&request.target, request.op.into()).await {
        // The target of a rename, so that the user can decide about it.
        Ok(Reply::Taken(there)) => {
            let failure = FileFailure::Exists;
            let entry = there.entry;
            let body = json!({
                "error": failure.to_string(),
                "code": failure.code(),
                "kind": entry.kind,
                "size": entry.size,
                "modified": entry.modified,
            });
            (StatusCode::CONFLICT, Json(body)).into_response()
        }
        Ok(reply) => Json(reply).into_response(),
        Err(failure) if asks(&failure) => {
            refused(&failure, app.files.stored(&request.target).await)
        }
        Err(failure) => failed(&failure),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Upload,
    Download,
    Delete,
    Permissions,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Create {
    target: Endpoint,
    kind: Kind,
    #[serde(default)]
    folder: String,
    #[serde(default)]
    entries: Vec<PlannedEntry>,
    #[serde(default)]
    paths: Vec<String>,
    files: Option<u32>,
    folders: Option<u32>,
}

async fn create(State(app): State<App>, Json(request): Json<Create>) -> Response {
    if !app.terminal.enabled() {
        return error(StatusCode::FORBIDDEN, DISABLED);
    }
    let paths = request.paths;
    let spec = match request.kind {
        Kind::Upload => TransferSpec::Upload {
            folder: request.folder,
            entries: request.entries,
        },
        Kind::Download => TransferSpec::Download { paths, to: None },
        Kind::Delete => TransferSpec::Delete { paths },
        // Never a mode that was not asked for.
        Kind::Permissions => match (request.files, request.folders) {
            (Some(files), Some(folders)) => TransferSpec::Permissions {
                paths,
                files,
                folders,
            },
            _ => {
                return error(
                    StatusCode::BAD_REQUEST,
                    "Give the permissions for files and for folders.",
                );
            }
        },
    };
    match app.files.transfer(&request.target, spec).await {
        Ok(view) => Json(view).into_response(),
        Err(failure) => failed(&failure),
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "lowercase", deny_unknown_fields)]
enum Action {
    Decide {
        #[serde(default)]
        all: Option<Choice>,
        #[serde(default)]
        files: HashMap<String, Choice>,
    },
    Approve {
        ticket: String,
    },
    Ticket,
    Cancel,
    Clear,
    Cleanup,
}

async fn act(
    State(app): State<App>,
    Path(id): Path<String>,
    Json(action): Json<Action>,
) -> Response {
    if !app.terminal.enabled() {
        return error(StatusCode::FORBIDDEN, DISABLED);
    }
    let files: &Manager = &app.files;
    let done = match action {
        Action::Decide { all, files: each } => files.decide(&id, Decision { all, files: each }),
        Action::Approve { ticket } => files.approve(&id, &ticket),
        Action::Ticket => {
            return match files.ticket(&id, &app.downloads) {
                Ok(url) => Json(json!({ "url": url })).into_response(),
                Err(failure) => failed(&failure),
            };
        }
        Action::Cancel => {
            files.cancel(&id);
            Ok(())
        }
        Action::Clear => {
            return match files.clear(&id) {
                Ok(view) => Json(view).into_response(),
                Err(failure) => failed(&failure),
            };
        }
        Action::Cleanup => files.cleanup(&id).await,
    };
    match done.and_then(|()| files.view(&id)) {
        Ok(view) => Json(view).into_response(),
        Err(failure) => failed(&failure),
    }
}

/// A request body as a reader.
struct Incoming {
    data: BodyDataStream,
    chunk: Bytes,
}
impl AsyncRead for Incoming {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        while self.chunk.is_empty() {
            match ready!(self.data.poll_next_unpin(cx)) {
                None => return Poll::Ready(Ok(())),
                Some(Ok(chunk)) => self.chunk = chunk,
                Some(Err(_)) => return Poll::Ready(Err(io::ErrorKind::ConnectionAborted.into())),
            }
        }
        let count = buf.remaining().min(self.chunk.len());
        buf.put_slice(&self.chunk.split_to(count));
        Poll::Ready(Ok(()))
    }
}

async fn receive(
    State(app): State<App>,
    Path((id, index)): Path<(String, usize)>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    // Nothing is found while files are off, since none can be created then.
    if app.files.view(&id).is_err() {
        return failed(&FileFailure::NotFound);
    }
    if !app.terminal.enabled() {
        return error(StatusCode::FORBIDDEN, DISABLED);
    }
    let length = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok()?.parse::<u64>().ok());
    let planned = app.files.planned(&id, index);
    if length.is_some() && planned.is_some() && length != planned {
        return error(
            StatusCode::BAD_REQUEST,
            "The size of the file differs from the plan.",
        );
    }
    let body = Incoming {
        data: body.into_data_stream(),
        chunk: Bytes::new(),
    };
    match app.files.receive(&id, index, body).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(failure) => failed(&failure),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Watch {
    target: Endpoint,
}

/// The transfers of this runtime. While the page keeps the socket open, the
/// session of the host stays.
async fn watch(State(app): State<App>, Json(request): Json<Watch>) -> Response {
    if !app.terminal.enabled() {
        return error(StatusCode::FORBIDDEN, DISABLED);
    }
    if let Err(failure) = app.files.cache.protocol(&request.target).await {
        return failed(&failure);
    }
    let files = app.files.clone();
    let ticket = app.streams.issue(streams::Access::Terminal, move || {
        Box::pin(async move { frames(files, request.target) })
    });
    match ticket {
        Some(ticket) => Json(ticket).into_response(),
        None => error(StatusCode::TOO_MANY_REQUESTS, "Too many open streams"),
    }
}

/// Every frame holds all rows, so that nothing can be missed.
fn rows(files: &Manager) -> String {
    json!({"type": "transfers", "items": files.list()}).to_string()
}
pub(super) fn frames(files: Manager, target: Endpoint) -> streams::Frames {
    let hold = files.hold(&target);
    // Before the first look, so that no later change is missed.
    let reader = files.feed();
    let first = rows(&files);
    let next = streams::frames(reader, move |_| {
        let _held = &hold;
        Some(vec![rows(&files)])
    });
    Box::pin(stream::iter([first]).chain(next))
}
