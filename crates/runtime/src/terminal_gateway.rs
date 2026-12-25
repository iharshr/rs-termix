use super::*;
use crate::ssh::{Engine, SshError};
use axum::{
    extract::{
        Path,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::HeaderMap,
};
use futures_util::SinkExt;
use rs_termix_core::{Host, ScriptRun};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};
#[derive(Clone)]
struct Destination {
    host: Host,
    directory: Option<String>,
    script: Option<ScriptRun>,
    saved: bool,
}

impl Destination {
    // A ticket can sit in the browser while its terminal component loads.
    // Recheck the reviewed destination immediately before opening the PTY.
    async fn current(&self, store: &Store) -> bool {
        !self.saved
            || matches!(store.get_host(&self.host.id).await, Ok(Some(h))
            if h.address == self.host.address && h.port == self.host.port && h.username == self.host.username)
    }
}

pub struct TerminalState {
    token: String,
    enabled: bool,
    tickets: tokio::sync::Mutex<HashMap<String, (Instant, Destination)>>,
    engine: Engine,
}
impl TerminalState {
    /// `engine` is the one that the rest of the server uses, so that its
    /// questions reach the page.
    pub(crate) fn new(enabled: bool, engine: Engine) -> Self {
        Self {
            token: format!("{}{}", uuid::Uuid::new_v4(), uuid::Uuid::new_v4()),
            enabled,
            tickets: Default::default(),
            engine,
        }
    }
    /// Explain on the screen and in a control message.
    async fn refuse(&self, mut socket: WebSocket, code: &str, text: &str) {
        let frame = json!({"type": "state", "state": "failed", "code": code, "message": text});
        let _ = socket.send(Message::Text(frame.to_string().into())).await;
        let _ = socket.close().await;
    }
    async fn issue(&self, target: Destination) -> Option<String> {
        let mut tickets = self.tickets.lock().await;
        tickets.retain(|_, (when, _)| when.elapsed() < Duration::from_secs(30));
        if tickets.len() >= 64 {
            return None;
        }
        loop {
            let token = uuid::Uuid::new_v4().to_string();
            if let std::collections::hash_map::Entry::Vacant(entry) = tickets.entry(token.clone()) {
                entry.insert((Instant::now(), target));
                return Some(token);
            }
        }
    }
    async fn consume(&self, ticket: &str, host_id: &str) -> Option<Destination> {
        self.tickets
            .lock()
            .await
            .remove(ticket)
            .filter(|(when, target)| {
                when.elapsed() < Duration::from_secs(30) && target.host.id == host_id
            })
            .map(|(_, target)| target)
    }
    pub fn fragment(&self) -> String {
        format!("#token={}", self.token)
    }
    pub fn enabled(&self) -> bool {
        self.enabled
    }
    pub fn authorized(&self, headers: &HeaderMap) -> bool {
        headers
            .get(header::AUTHORIZATION)
            .and_then(|h| h.to_str().ok())
            == Some(format!("Bearer {}", self.token).as_str())
    }
}
#[derive(Deserialize)]
#[serde(untagged)]
pub enum Ticket {
    Saved(SavedTicket),
    Quick(QuickTicket),
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SavedTicket {
    #[serde(rename = "hostId")]
    host_id: String,
    expected: Option<QuickHost>,
    directory: Option<String>,
    script: Option<ScriptRun>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuickTicket {
    quick: QuickHost,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuickHost {
    address: String,
    port: u16,
    username: String,
}
impl QuickHost {
    pub(super) fn matches(&self, host: &Host) -> bool {
        self.address == host.address && self.port == host.port && self.username == host.username
    }

    fn snapshot(self) -> rs_termix_core::Host {
        rs_termix_core::Host {
            id: format!("quick-{}", uuid::Uuid::new_v4()),
            name: "Quick Connect".into(),
            address: self.address,
            port: self.port,
            username: self.username,
            folder: String::new(),
            tags: vec![],
            pinned: false,
        }
    }
}
pub async fn ticket(State(app): State<App>, headers: HeaderMap, bytes: Bytes) -> Response {
    if !app.terminal.enabled() {
        return error(
            StatusCode::FORBIDDEN,
            "Terminal is disabled. Restart serve with --enable-terminal to opt in.",
        );
    }
    if !app.terminal.authorized(&headers) {
        return error(
            StatusCode::UNAUTHORIZED,
            "Open the startup URL containing the terminal authorization fragment",
        );
    }
    let request: Ticket = match serde_json::from_slice(&bytes) {
        Ok(v) => v,
        Err(_) => {
            return error(
                StatusCode::BAD_REQUEST,
                "Supply a saved host ID or a Quick Connect destination.",
            );
        }
    };
    let target = match request {
        Ticket::Quick(quick) => Destination {
            host: quick.quick.snapshot(),
            directory: None,
            script: None,
            saved: false,
        },
        Ticket::Saved(saved) => {
            if let Some(path) = &saved.directory
                && (saved.expected.is_none() || !rs_termix_core::valid_directory(path))
            {
                return error(
                    StatusCode::BAD_REQUEST,
                    "Review the host and choose a valid directory.",
                );
            }
            let host = match app.store.get_host(&saved.host_id).await {
                Ok(Some(host)) => host,
                Ok(None) => return error(StatusCode::NOT_FOUND, "Host not found"),
                Err(_) => return error(StatusCode::INTERNAL_SERVER_ERROR, "Could not read host"),
            };
            if saved
                .expected
                .as_ref()
                .is_some_and(|expected| !expected.matches(&host))
            {
                return error(
                    StatusCode::CONFLICT,
                    "Host changed. Reopen it from Hosts to review the destination.",
                );
            }
            if let Some(run) = &saved.script {
                if saved.expected.is_none() || saved.directory.is_some() {
                    return error(
                        StatusCode::BAD_REQUEST,
                        "Review the saved script and its destination.",
                    );
                }
                if app.store.prepare_script(&host, run).await.is_err() {
                    return error(
                        StatusCode::CONFLICT,
                        "Script or inputs changed. Review the preview again.",
                    );
                }
            }
            Destination {
                host,
                directory: saved.directory,
                script: saved.script,
                saved: true,
            }
        }
    };
    let host = &target.host;
    if !rs_termix_core::valid_address(&host.address)
        || !rs_termix_core::valid_username(&host.username)
        || host.port == 0
    {
        return error(StatusCode::BAD_REQUEST, "Invalid terminal host profile");
    }
    let host_id = host.id.clone();
    let Some(token) = app.terminal.issue(target).await else {
        return error(
            StatusCode::TOO_MANY_REQUESTS,
            "Too many pending terminal requests",
        );
    };
    Json(json!({"hostId":host_id,"ticket":token})).into_response()
}
pub async fn upgrade(
    State(app): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    if !app.terminal.enabled() {
        return error(
            StatusCode::FORBIDDEN,
            "Terminal disabled; restart with --enable-terminal",
        );
    }
    if headers.get(header::ORIGIN).and_then(|v| v.to_str().ok())
        != Some(format!("http://{}", app.authority).as_str())
    {
        return error(StatusCode::FORBIDDEN, "Matching Origin required");
    }
    // Room for a large paste in one message. The session applies backpressure.
    ws.max_message_size(crate::terminal::MESSAGE_LIMIT)
        .max_frame_size(crate::terminal::MESSAGE_LIMIT)
        .on_upgrade(move |mut socket| async move {
            let first = tokio::time::timeout(Duration::from_secs(10), socket.recv()).await;
            let Ok(Some(Ok(Message::Text(ticket)))) = first else {
                let _ = socket.close().await;
                return;
            };
            let Some(target) = app.terminal.consume(ticket.as_str(), &id).await else {
                let _ = socket.close().await;
                return;
            };
            if !target.current(&app.store).await {
                let text = "Host changed. Reopen it from Hosts to review the destination.";
                let code = SshError::HostChanged.code();
                return app.terminal.refuse(socket, code, text).await;
            }
            // A script can change between preview, ticket issuance and consumption.
            // Rebuild the command from SQLite just before dispatch, once per ticket.
            let script = match target.script {
                Some(run) => match app.store.prepare_script(&target.host, &run).await {
                    Ok(prepared) => Some(prepared),
                    Err(_) => {
                        let text = "Script changed. Reopen Scripts to review it.";
                        return app.terminal.refuse(socket, "script-changed", text).await;
                    }
                },
                None => None,
            };
            let engine = app.terminal.engine.clone();
            crate::terminal::run(socket, engine, target.host, target.directory, script).await;
        })
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ssh::testing::{Lab, options};
    #[tokio::test]
    async fn tickets_are_single_use_host_bound_and_expire() {
        let lab = Lab::new(options()).await;
        let state = TerminalState::new(true, lab.engine.clone());
        let host = rs_termix_core::Host {
            id: "host-a".into(),
            name: "Test".into(),
            address: "example.test".into(),
            port: 22,
            username: "user".into(),
            folder: String::new(),
            tags: vec![],
            pinned: false,
        };
        let target = Destination {
            host,
            directory: Some("/srv/one two".into()),
            script: None,
            saved: true,
        };
        let first = state.issue(target.clone()).await.unwrap();
        let second = state.issue(target.clone()).await.unwrap();
        assert_ne!(first, second);
        assert_eq!(
            state.consume(&first, "host-a").await.unwrap().directory,
            target.directory
        );
        assert!(state.consume(&first, "host-a").await.is_none());
        for (ticket, when) in [
            ("valid", Instant::now()),
            ("wrong-host", Instant::now()),
            ("expired", Instant::now() - Duration::from_secs(31)),
        ] {
            state
                .tickets
                .lock()
                .await
                .insert(ticket.into(), (when, target.clone()));
        }
        assert!(state.consume("valid", "host-a").await.is_some());
        assert!(state.consume("valid", "host-a").await.is_none());
        assert!(state.consume("unknown", "host-a").await.is_none());
        assert!(state.consume("wrong-host", "host-b").await.is_none());
        assert!(state.consume("wrong-host", "host-a").await.is_none());
        assert!(state.consume("expired", "host-a").await.is_none());
    }
    #[tokio::test]
    async fn terminal_authorization_is_explicit() {
        let lab = Lab::new(options()).await;
        let disabled = TerminalState::new(false, lab.engine.clone());
        assert!(!disabled.authorized(&HeaderMap::new()));
        assert!(!disabled.enabled());
        let enabled = TerminalState::new(true, lab.engine.clone());
        let mut headers = HeaderMap::new();
        assert!(!enabled.authorized(&headers));
        headers.insert(
            header::AUTHORIZATION,
            format!("Bearer {}", enabled.token).parse().unwrap(),
        );
        assert!(enabled.authorized(&headers));
        headers.insert(header::AUTHORIZATION, "Bearer incorrect".parse().unwrap());
        assert!(!enabled.authorized(&headers));
    }
}
