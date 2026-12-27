//! `POST /api/stats`. Live values go through `/api/stream/{id}`.
use crate::{
    App, error, ssh,
    streams::{self, Access},
};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::post,
};
use futures_util::FutureExt;
use rs_termix_core::Endpoint;
use serde::Deserialize;
use serde_json::json;

const BODY: usize = 16 * 1024;

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "lowercase", deny_unknown_fields)]
enum Request {
    // With braces, because serde ignores unknown fields of a unit variant.
    Watch {},
    Connect { target: Endpoint },
    Processes { target: Endpoint },
    Monitor { target: Endpoint, on: bool },
}

pub(crate) fn routes() -> Router<App> {
    Router::new().route(
        "/api/stats",
        post(handle).layer(DefaultBodyLimit::max(BODY)),
    )
}

async fn handle(State(app): State<App>, body: Bytes) -> Response {
    if !app.terminal.enabled() {
        return error(
            StatusCode::FORBIDDEN,
            "Server stats require --enable-terminal",
        );
    }
    let Ok(request) = serde_json::from_slice(&body) else {
        return error(StatusCode::BAD_REQUEST, "Invalid stats request");
    };
    let manager = app.stats.clone();
    let ticket = match request {
        Request::Watch {} => app.streams.issue(Access::Terminal, move || {
            async move {
                let reader = manager.watch();
                streams::frames(reader, move |batch| match batch.skipped {
                    0 => streams::items("hosts", &batch.items),
                    _ => streams::items("hosts", &manager.snapshot()),
                })
            }
            .boxed()
        }),
        Request::Processes { target } => app.streams.issue(Access::Terminal, move || {
            async move {
                let reader = manager.processes(&target);
                streams::frames(reader, |batch| streams::items("processes", &batch.items))
            }
            .boxed()
        }),
        Request::Connect { target } => {
            if let Some(reason) = manager.refusal(&target).await {
                return error(StatusCode::BAD_REQUEST, reason);
            }
            return match manager.connect(&target).await {
                Ok(()) => Json(json!({})).into_response(),
                Err(failed) => ssh::http::failure(StatusCode::BAD_REQUEST, &failed),
            };
        }
        Request::Monitor { target, on } => {
            return match manager.set_monitor(&target, on).await {
                Ok(()) => Json(json!({"monitor": on})).into_response(),
                // The store and the manager word these for the user.
                Err(failed) => error(StatusCode::BAD_REQUEST, failed.to_string()),
            };
        }
    };
    match ticket {
        Some(ticket) => Json(ticket).into_response(),
        None => error(
            StatusCode::TOO_MANY_REQUESTS,
            "Too many open streams. Close one and retry.",
        ),
    }
}
