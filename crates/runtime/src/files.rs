use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use std::time::Duration;
mod failure;
mod ftp;
mod sftp;
pub(crate) use failure::FileFailure;
const LIMIT: usize = 8 * 1024 * 1024;
/// Longest silence tolerated from a server before an operation is abandoned.
const IDLE: Duration = Duration::from_secs(60);
/// Backstop against a server that trickles data forever.
const CEILING: Duration = Duration::from_secs(15 * 60);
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) saved_path: Option<String>,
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
/// One network step: it must make progress within `idle`.
async fn within<T, E: Into<anyhow::Error>>(
    idle: Duration,
    step: impl std::future::Future<Output = Result<T, E>>,
) -> anyhow::Result<T> {
    tokio::time::timeout(idle, step)
        .await
        .map_err(|_| FileFailure::Timeout)?
        .map_err(Into::into)
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum BookmarkAction {
    List,
    Save,
    Remove,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct BookmarkRequest {
    host_id: String,
    address: String,
    port: u16,
    username: String,
    action: BookmarkAction,
    path: Option<String>,
}

// Bookmarks belong to the selected runtime. No SFTP connection or credential
// is needed to read them or change the set stored on this device.
pub(super) async fn bookmarks(
    State(app): State<App>,
    Json(req): Json<BookmarkRequest>,
) -> Response {
    let host = match app.store.get_host(&req.host_id).await {
        Ok(Some(host)) => host,
        Ok(None) => return error(StatusCode::NOT_FOUND, "Saved host not found"),
        Err(_) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Could not read saved host",
            );
        }
    };
    if host.address != req.address || host.port != req.port || host.username != req.username {
        return error(
            StatusCode::CONFLICT,
            "Host changed. Reopen Files to review the destination.",
        );
    }
    if req
        .path
        .as_deref()
        .is_some_and(|path| !rs_termix_core::valid_directory(path))
    {
        return error(
            StatusCode::BAD_REQUEST,
            "Choose a valid directory of up to 4096 bytes.",
        );
    }
    let result = match (req.action, req.path.as_deref()) {
        (BookmarkAction::List, None) => app.store.list_bookmarks(&host).await,
        (BookmarkAction::Save, Some(path)) => app.store.save_bookmark(&host, path).await,
        (BookmarkAction::Remove, Some(path)) => app.store.remove_bookmark(&host, path).await,
        _ => {
            return error(
                StatusCode::BAD_REQUEST,
                "Provide a directory only when saving or removing a bookmark.",
            );
        }
    };
    match result {
        Ok(paths) => Json(json!({"paths":paths})).into_response(),
        Err(_) => error(
            StatusCode::CONFLICT,
            "Could not update bookmarks. Check the profile and the limit of 64 folders per host.",
        ),
    }
}

pub(super) async fn handle(State(app): State<App>, Json(req): Json<FileRequest>) -> Response {
    if !app.terminal.enabled() {
        return error(
            StatusCode::FORBIDDEN,
            "File access requires --enable-terminal",
        );
    }
    let host = match app.store.get_host(&req.host_id).await {
        Ok(Some(host)) => host,
        Ok(None) => return error(StatusCode::NOT_FOUND, "Saved host not found"),
        Err(_) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Could not read saved hosts",
            );
        }
    };
    match execute(&app.store, host, req).await {
        Ok(reply) => Json(reply).into_response(),
        Err(e) if is_conflict(&e) => error(StatusCode::CONFLICT, "Destination already exists"),
        // `execute` only returns conflicts and `FileFailure`s, which are safe to show.
        Err(e) => error(StatusCode::BAD_REQUEST, e.to_string()),
    }
}
/// Every error is either a conflict or a [`FileFailure`].
pub(super) async fn execute(
    store: &rs_termix_core::Store,
    host: rs_termix_core::Host,
    req: FileRequest,
) -> anyhow::Result<FileReply> {
    attempt(store, host, req).await.map_err(|e| {
        if is_conflict(&e) || e.is::<FileFailure>() {
            e
        } else {
            FileFailure::other(&e.to_string()).into()
        }
    })
}
async fn attempt(
    store: &rs_termix_core::Store,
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
        rs_termix_core::valid_directory(&req.path)
            && req.password.len() <= 4096
            && !req.password.chars().any(char::is_control),
        "Invalid input"
    );
    anyhow::ensure!(
        matches!(
            req.action.as_str(),
            "list" | "mkdir" | "upload" | "download"
        ) || (req.action == "upload_copy" && req.protocol == "sftp" && !req.replace),
        "Invalid action"
    );
    anyhow::ensure!(
        req.data.len() <= LIMIT.div_ceil(3) * 4,
        FileFailure::TooLarge
    );
    let bytes = STANDARD.decode(&req.data)?;
    anyhow::ensure!(bytes.len() <= LIMIT, FileFailure::TooLarge);
    within(CEILING, async {
        match req.protocol.as_str() {
            "sftp" => {
                anyhow::ensure!(
                    req.password.is_empty(),
                    "SFTP requires key or agent authentication"
                );
                let key = within(IDLE, crate::identity::resolve(store, &(&host).into())).await?;
                sftp::run(&host, &req, &bytes, key.as_ref()).await
            }
            "ftp" => ftp::run(&host, &req, &bytes).await,
            _ => anyhow::bail!("Select SFTP or explicit plain FTP"),
        }
    })
    .await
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
        let store = rs_termix_core::Store::open(std::path::Path::new(":memory:"))
            .await
            .unwrap();
        let error = execute(&store, host, req).await.err().unwrap();
        assert_eq!(error.to_string(), "File operation failed: Profile changed");
    }
    #[tokio::test]
    async fn oversized_upload_states_the_limit() {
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
            address: host.address.clone(),
            username: host.username.clone(),
            port: 1,
            protocol: "ftp".into(),
            password: String::new(),
            action: "upload".into(),
            path: "large".into(),
            data: STANDARD.encode(vec![0; LIMIT + 1]),
            replace: false,
        };
        let store = rs_termix_core::Store::open(std::path::Path::new(":memory:"))
            .await
            .unwrap();
        let error = execute(&store, host, req).await.err().unwrap();
        assert_eq!(error.downcast_ref(), Some(&FileFailure::TooLarge));
    }
}
