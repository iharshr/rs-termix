use super::*;
use crate::ssh::{Engine as Ssh, EngineChoice, Interaction, Purpose, SftpStream, SshError, Target};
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
/// For removing the temporary file of an interrupted replacement.
const CLEANUP: Duration = Duration::from_secs(20);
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
    match execute_with(&app.ssh, host, req).await {
        Ok(reply) => Json(reply).into_response(),
        Err(e) => refusal(&e),
    }
}
/// `execute_with` only returns conflicts and `FileFailure`s, which are safe to
/// show. A failure of the SSH engine also carries its code and, for a changed
/// host key, both fingerprints.
fn refusal(failure: &anyhow::Error) -> Response {
    if is_conflict(failure) {
        return error(StatusCode::CONFLICT, "Destination already exists");
    }
    let mut body = json!({ "error": failure.to_string() });
    if let Some(cause) = failure.downcast_ref().and_then(FileFailure::ssh) {
        body["code"] = cause.code().into();
        if let Some(keys) = crate::ssh::http::host_key(cause) {
            body["hostKey"] = keys;
        }
    }
    (StatusCode::BAD_REQUEST, Json(body)).into_response()
}
/// Every error is either a conflict or a [`FileFailure`]. SFTP uses the engine
/// that is selected for the host, and may ask the user through its broker.
pub(super) async fn execute_with(
    engine: &Ssh,
    host: rs_termix_core::Host,
    req: FileRequest,
) -> anyhow::Result<FileReply> {
    attempt(engine, host, req).await.map_err(shown)
}
fn shown(e: anyhow::Error) -> anyhow::Error {
    if is_conflict(&e) || e.is::<FileFailure>() {
        return e;
    }
    FileFailure::other(&e.to_string()).into()
}
async fn attempt(
    engine: &Ssh,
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
    match req.protocol.as_str() {
        "sftp" => {
            anyhow::ensure!(
                req.password.is_empty(),
                "SFTP does not take a password with the request"
            );
            let target = Target::new(&host).map_err(FileFailure::Ssh)?;
            let choice = engine.route(&target).await.map_err(FileFailure::Ssh)?;
            if choice == EngineChoice::Builtin {
                return over_engine(engine, &target, &req, &bytes).await;
            }
            within(CEILING, async {
                let key = within(
                    IDLE,
                    crate::identity::resolve(engine.store(), &(&host).into()),
                )
                .await?;
                sftp::run(&host, &req, &bytes, key.as_ref()).await
            })
            .await
        }
        "ftp" => within(CEILING, ftp::run(&host, &req, &bytes)).await,
        _ => anyhow::bail!("Select SFTP or explicit plain FTP"),
    }
}
impl FileRequest {
    /// Whether it changes nothing on the server.
    fn reading(&self) -> bool {
        matches!(self.action.as_str(), "list" | "download")
    }
}
/// One SFTP session on the shared connection. A lost connection is replaced once,
/// but only if the server cannot have changed anything yet.
async fn over_engine(
    engine: &Ssh,
    target: &Target,
    req: &FileRequest,
    bytes: &[u8],
) -> anyhow::Result<FileReply> {
    let mut retried = false;
    loop {
        // Both steps can wait for the user, so neither is under our time limit.
        // The engine has limits of its own.
        let lease = engine
            .connect(target, Interaction::Ask(Purpose::Files))
            .await
            .map_err(FileFailure::Ssh)?;
        let error = match lease.sftp().await {
            Ok(stream) => match on_stream(engine, target, stream, req, bytes).await {
                Err(failed) if failed.ended && req.reading() => failed.error,
                result => return result.map_err(|failed| failed.error),
            },
            // The connection that was asked is gone, before anything began. A
            // timeout means that it is still there and would not answer again.
            Err(SshError::Closed) => FileFailure::Ssh(SshError::Closed).into(),
            Err(e) => return Err(FileFailure::Ssh(e).into()),
        };
        if retried {
            return Err(error);
        }
        retried = true;
    }
}
/// Run the request once. A temporary file that it could not remove is removed in
/// the background.
async fn on_stream(
    engine: &Ssh,
    target: &Target,
    stream: SftpStream,
    req: &FileRequest,
    bytes: &[u8],
) -> Result<FileReply, sftp::Failed> {
    let mut result = sftp::run_builtin(stream, req, bytes).await;
    if let Err(failed) = &mut result
        && let Some(path) = failed.leftover.take()
    {
        tokio::spawn(remove_leftover(engine.clone(), target.clone(), path));
    }
    result
}
/// One attempt to delete the temporary file of a replacement that could not. `path` has a random name that only that replacement used. Asks
/// nothing, touches nothing else and reports nothing: the user already has the
/// error, and an outage usually prevents this too.
async fn remove_leftover(engine: Ssh, target: Target, path: String) {
    let removal = async {
        let lease = engine.connect(&target, Interaction::Silent).await?;
        sftp::remove(lease.sftp().await?, &path).await
    };
    if !matches!(tokio::time::timeout(CLEANUP, removal).await, Ok(Ok(()))) {
        log::warn!("sftp temporary file may remain after a failed replacement");
    }
}

#[cfg(test)]
mod tests;
