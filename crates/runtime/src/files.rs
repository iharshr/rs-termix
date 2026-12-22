use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use std::time::Duration;
mod ftp;
mod sftp;
const LIMIT: usize = 8 * 1024 * 1024;
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FileRequest {
    pub(super) host_id: String,
    pub(super) address: String,
    pub(super) port: u16,
    pub(super) username: String,
    pub(super) protocol: String,
    #[serde(default)]
    pub(super) password: String,
    pub(super) action: String,
    pub(super) path: String,
    #[serde(default)]
    pub(super) data: String,
    #[serde(default)]
    pub(super) replace: bool,
}
#[derive(Default, Serialize)]
pub(super) struct FileReply {
    pub(super) entries: Vec<FileEntry>,
    pub(super) data: String,
}
#[derive(Serialize)]
pub(super) struct FileEntry {
    pub(super) name: String,
    pub(super) directory: bool,
    pub(super) size: u64,
}
#[derive(Debug)]
struct Conflict;
impl std::fmt::Display for Conflict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Destination already exists")
    }
}
impl std::error::Error for Conflict {}
pub(super) fn is_conflict(error: &anyhow::Error) -> bool {
    error.is::<Conflict>()
}
pub(super) async fn handle(State(app): State<App>, Json(req): Json<FileRequest>) -> Response {
    if !app.terminal.enabled() {
        return error(
            StatusCode::FORBIDDEN,
            "File access requires --enable-terminal",
        );
    }
    let host = match app.store.list_hosts().await {
        Ok(hosts) => match hosts.into_iter().find(|h| h.id == req.host_id) {
            Some(h) => h,
            None => return error(StatusCode::NOT_FOUND, "Saved host not found"),
        },
        Err(_) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Could not read saved hosts",
            );
        }
    };
    match execute(host, req).await {
        Ok(reply) => Json(reply).into_response(),
        Err(e) if is_conflict(&e) => error(StatusCode::CONFLICT, "Destination already exists"),
        Err(_) => error(
            StatusCode::BAD_REQUEST,
            "File operation failed. Check destination, permissions, authentication and host trust.",
        ),
    }
}
pub(super) async fn execute(
    host: rs_termix_core::Host,
    req: FileRequest,
) -> anyhow::Result<FileReply> {
    anyhow::ensure!(
        host.id == req.host_id
            && host.address == req.address
            && host.username == req.username
            && host.port == req.port,
        "Profile changed"
    );
    anyhow::ensure!(
        rs_termix_core::valid_address(&host.address)
            && rs_termix_core::valid_username(&host.username)
            && host.port > 0,
        "Invalid host"
    );
    anyhow::ensure!(
        !req.path.is_empty()
            && req.path.len() <= 4096
            && !req.path.chars().any(char::is_control)
            && req.password.len() <= 4096
            && !req.password.chars().any(char::is_control),
        "Invalid input"
    );
    anyhow::ensure!(
        ["list", "mkdir", "upload", "download"].contains(&req.action.as_str()),
        "Invalid action"
    );
    anyhow::ensure!(req.data.len() <= LIMIT.div_ceil(3) * 4, "File too large");
    let bytes = STANDARD.decode(&req.data)?;
    anyhow::ensure!(bytes.len() <= LIMIT, "File too large");
    tokio::time::timeout(Duration::from_secs(60), async {
        match req.protocol.as_str() {
            "sftp" => {
                anyhow::ensure!(
                    req.password.is_empty(),
                    "SFTP requires key or agent authentication"
                );
                sftp::run(&host, &req, &bytes).await
            }
            "ftp" => ftp::run(&host, &req, &bytes).await,
            _ => anyhow::bail!("Select SFTP or explicit plain FTP"),
        }
    })
    .await?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn files_reject_changed_profile_before_connecting() {
        let host = rs_termix_core::Host {
            id: "test".into(),
            name: "test".into(),
            address: "127.0.0.1".into(),
            username: "test".into(),
            port: 1,
            folder: String::new(),
            tags: vec![],
            pinned: false,
        };
        let req = FileRequest {
            host_id: host.id.clone(),
            address: "192.0.2.1".into(),
            username: host.username.clone(),
            port: 1,
            protocol: "ftp".into(),
            password: String::new(),
            action: "list".into(),
            path: ".".into(),
            data: String::new(),
            replace: false,
        };
        assert!(execute(host, req).await.is_err());
    }
}
