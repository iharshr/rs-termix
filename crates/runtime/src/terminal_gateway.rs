use super::*;
use axum::{
    extract::{
        Path,
        ws::{Message, WebSocketUpgrade},
    },
    http::HeaderMap,
};
use futures_util::SinkExt;
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};
pub struct TerminalState {
    token: String,
    enabled: bool,
    tickets: tokio::sync::Mutex<HashMap<String, (Instant, rs_termix_core::Host)>>,
}
impl TerminalState {
    pub fn new(enabled: bool) -> Self {
        Self {
            token: format!("{}{}", uuid::Uuid::new_v4(), uuid::Uuid::new_v4()),
            enabled,
            tickets: Default::default(),
        }
    }
    async fn issue(&self, host: rs_termix_core::Host) -> Option<String> {
        let mut tickets = self.tickets.lock().await;
        tickets.retain(|_, (when, _)| when.elapsed() < Duration::from_secs(30));
        if tickets.len() >= 64 {
            return None;
        }
        loop {
            let token = uuid::Uuid::new_v4().to_string();
            if let std::collections::hash_map::Entry::Vacant(entry) = tickets.entry(token.clone()) {
                entry.insert((Instant::now(), host));
                return Some(token);
            }
        }
    }
    async fn consume(&self, ticket: &str, host_id: &str) -> Option<rs_termix_core::Host> {
        self.tickets
            .lock()
            .await
            .remove(ticket)
            .filter(|(when, host)| when.elapsed() < Duration::from_secs(30) && host.id == host_id)
            .map(|(_, host)| host)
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
pub struct Ticket {
    #[serde(rename = "hostId")]
    host_id: String,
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
        Err(_) => return error(StatusCode::BAD_REQUEST, "Expected hostId"),
    };
    let host = match app.store.list_hosts().await {
        Ok(v) => v.into_iter().find(|h| h.id == request.host_id),
        Err(_) => return error(StatusCode::INTERNAL_SERVER_ERROR, "Could not read host"),
    };
    let Some(host) = host else {
        return error(StatusCode::NOT_FOUND, "Host not found");
    };
    if !rs_termix_core::valid_address(&host.address)
        || !rs_termix_core::valid_username(&host.username)
        || host.port == 0
    {
        return error(StatusCode::BAD_REQUEST, "Invalid terminal host profile");
    }
    let Some(token) = app.terminal.issue(host).await else {
        return error(
            StatusCode::TOO_MANY_REQUESTS,
            "Too many pending terminal requests",
        );
    };
    Json(json!({"ticket":token})).into_response()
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
    ws.max_message_size(65536)
        .max_frame_size(65536)
        .on_upgrade(move |mut socket| async move {
            let first = tokio::time::timeout(Duration::from_secs(10), socket.recv()).await;
            let Ok(Some(Ok(Message::Text(ticket)))) = first else {
                let _ = socket.close().await;
                return;
            };
            let Some(host) = app.terminal.consume(ticket.as_str(), &id).await else {
                let _ = socket.close().await;
                return;
            };
            crate::terminal::run(socket, host).await;
        })
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn tickets_are_single_use_host_bound_and_expire() {
        let state = TerminalState::new(true);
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
        let first = state.issue(host.clone()).await.unwrap();
        let second = state.issue(host.clone()).await.unwrap();
        assert_ne!(first, second);
        assert!(state.consume(&first, "host-a").await.is_some());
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
                .insert(ticket.into(), (when, host.clone()));
        }
        assert!(state.consume("valid", "host-a").await.is_some());
        assert!(state.consume("valid", "host-a").await.is_none());
        assert!(state.consume("unknown", "host-a").await.is_none());
        assert!(state.consume("wrong-host", "host-b").await.is_none());
        assert!(state.consume("wrong-host", "host-a").await.is_none());
        assert!(state.consume("expired", "host-a").await.is_none());
    }
    #[test]
    fn terminal_authorization_is_explicit() {
        let disabled = TerminalState::new(false);
        assert!(!disabled.authorized(&HeaderMap::new()));
        assert!(!disabled.enabled());
        let enabled = TerminalState::new(true);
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
