use super::{Client, FileRow, MainWindow};
use base64::{Engine, engine::general_purpose::STANDARD};
use slint::{Model, ModelRc, VecModel};
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    rc::Rc,
};

const FILE_LIMIT: u64 = 8 * 1024 * 1024;
#[derive(Clone)]
struct Item {
    local: PathBuf,
    relative: String,
    directory: bool,
    size: u64,
}
#[derive(Clone, Copy)]
enum UploadDecision {
    Continue,
    Replace,
    KeepBoth,
}
struct Batch {
    host: rs_termix_core::Host,
    protocol: String,
    password: String,
    destination: String,
    remaining: VecDeque<Item>,
    completed: usize,
    copied_path: Option<String>,
    conflict: bool,
}
#[derive(Default)]
pub(super) struct Manager {
    host: Option<rs_termix_core::Host>,
    staged: Vec<Item>,
    batch: Option<Batch>,
    busy: bool,
    staging: bool,
    pending: Vec<PathBuf>,
    listed: Option<(String, String)>,
}
fn join(base: &str, name: &str) -> String {
    format!("{}/{}", base.trim_end_matches('/'), name)
}
fn name_ok(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\'])
        && !name.chars().any(char::is_control)
}
fn reject_symlink_ancestors(path: &Path) -> anyhow::Result<()> {
    for ancestor in path.ancestors() {
        if ancestor.as_os_str().is_empty() {
            continue;
        }
        anyhow::ensure!(
            !std::fs::symlink_metadata(ancestor)?
                .file_type()
                .is_symlink(),
            "Symbolic links cannot be uploaded"
        );
    }
    Ok(())
}
fn stage(paths: Vec<PathBuf>) -> anyhow::Result<Vec<Item>> {
    fn walk(
        path: &Path,
        relative: String,
        depth: usize,
        total: &mut u64,
        out: &mut Vec<Item>,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            depth <= 24 && out.len() < 512,
            "Selection exceeds 512 entries or 24 folder levels"
        );
        let meta = std::fs::symlink_metadata(path)?;
        anyhow::ensure!(
            !meta.file_type().is_symlink(),
            "Symbolic links cannot be uploaded"
        );
        anyhow::ensure!(
            meta.is_dir() || meta.is_file(),
            "Only regular files and folders can be uploaded"
        );
        if meta.is_file() {
            anyhow::ensure!(meta.len() <= FILE_LIMIT, "Each file must be at most 8 MiB");
            *total += meta.len();
            anyhow::ensure!(*total <= 64 * 1024 * 1024, "Selection exceeds 64 MiB");
        }
        out.push(Item {
            local: path.to_owned(),
            relative: relative.clone(),
            directory: meta.is_dir(),
            size: if meta.is_file() { meta.len() } else { 0 },
        });
        if meta.is_dir() {
            let mut children = std::fs::read_dir(path)?
                .take(513)
                .collect::<Result<Vec<_>, _>>()?;
            anyhow::ensure!(children.len() <= 512, "Folder contains too many entries");
            children.sort_by_key(|e| e.file_name());
            for entry in children {
                let name = entry
                    .file_name()
                    .into_string()
                    .map_err(|_| anyhow::anyhow!("Names must be valid UTF-8"))?;
                anyhow::ensure!(name_ok(&name), "Unsupported file name");
                walk(
                    &entry.path(),
                    format!("{relative}/{name}"),
                    depth + 1,
                    total,
                    out,
                )?;
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    let mut total = 0;
    for path in paths {
        reject_symlink_ancestors(&path)?;
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| anyhow::anyhow!("Select a named file or folder"))?;
        anyhow::ensure!(name_ok(name), "Unsupported file name");
        walk(&path, name.to_owned(), 0, &mut total, &mut out)?;
    }
    Ok(out)
}
fn add_items(staged: &mut Vec<Item>, items: Vec<Item>) -> anyhow::Result<()> {
    let mut extra = Vec::new();
    for item in items {
        if let Some(other) = staged
            .iter()
            .chain(&extra)
            .find(|i| i.relative == item.relative)
        {
            anyhow::ensure!(
                other.local == item.local,
                "Multiple items share the same remote name"
            );
        } else {
            extra.push(item);
        }
    }
    let total: u64 = staged.iter().chain(&extra).map(|item| item.size).sum();
    anyhow::ensure!(
        staged.len() + extra.len() <= 512 && total <= 64 * 1024 * 1024,
        "Selection exceeds 512 entries or 64 MiB"
    );
    staged.extend(extra);
    Ok(())
}

fn selection_summary(items: &[Item]) -> String {
    let names = items
        .iter()
        .take(3)
        .map(|item| item.relative.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let more = if items.len() > 3 { " …" } else { "" };
    let bytes: u64 = items.iter().map(|item| item.size).sum();
    format!("{} entries · {bytes} bytes · {names}{more}", items.len())
}

fn read_staged(item: Item) -> anyhow::Result<String> {
    use std::io::Read;
    reject_symlink_ancestors(&item.local)?;
    let metadata = std::fs::symlink_metadata(&item.local)?;
    anyhow::ensure!(
        metadata.is_file() && metadata.len() == item.size && item.size <= FILE_LIMIT,
        "File changed after selection"
    );
    let mut bytes = Vec::with_capacity(item.size as usize);
    std::fs::File::open(&item.local)?
        .take(item.size + 1)
        .read_to_end(&mut bytes)?;
    anyhow::ensure!(
        bytes.len() as u64 == item.size,
        "File changed while reading"
    );
    Ok(STANDARD.encode(bytes))
}

async fn execute(
    engine: crate::ssh::Engine,
    reviewed: rs_termix_core::Host,
    protocol: String,
    password: String,
    action: String,
    path: String,
    upload: Option<(String, bool)>,
) -> anyhow::Result<crate::files::FileReply> {
    let (data, replace) = upload.unwrap_or_default();
    let fresh = engine
        .store()
        .get_host(&reviewed.id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("Host was removed; reopen Files"))?;
    anyhow::ensure!(
        fresh.address == reviewed.address
            && fresh.username == reviewed.username
            && fresh.port == reviewed.port,
        "Host changed; reopen Files and review destination"
    );
    let req = crate::files::FileRequest {
        host_id: reviewed.id,
        address: reviewed.address,
        username: reviewed.username,
        port: reviewed.port,
        protocol,
        password,
        action,
        path,
        data,
        replace,
    };
    crate::files::execute_with(&engine, fresh, req).await
}
/// The user closed the question of a sign-in, so the request never began.
fn sign_in_declined(error: &anyhow::Error) -> bool {
    use crate::files::FileFailure;
    matches!(
        error.downcast_ref::<FileFailure>(),
        Some(FileFailure::Ssh(error)) if super::prompts::declined(error)
    )
}
impl Client {
    /// The file was dropped on the Network page, or nowhere in particular and is a VPN
    /// profile.
    pub(super) fn for_network(
        &self,
        ui: &MainWindow,
        path: &std::path::Path,
        point: Option<(f32, f32)>,
    ) -> bool {
        ui.invoke_page_shown("network".into())
            && match point {
                Some((x, y)) => ui.invoke_inside_pane("network".into(), x, y),
                None => super::network::is_profile(path),
            }
    }
    pub(super) fn dropped(&self, ui: &MainWindow, path: PathBuf, point: Option<(f32, f32)>) {
        use slint::Model;
        let panels = ui.get_tool_panels();
        let mut files = panels
            .iter()
            .filter(|r| r.page == "files" && ui.invoke_tab_shown(r.id.clone()));
        let target = if let Some((x, y)) = point {
            files.find(|r| ui.invoke_inside_pane(r.id.clone(), x, y))
        } else {
            files.next().filter(|_| files.next().is_none())
        };
        let id = target
            .map(|r| r.id.to_string())
            .unwrap_or_else(|| "files:".to_owned());
        if id == "files:" {
            ui.set_sidebar("hosts".into());
            ui.invoke_navigate("destinations".into());
        }
        self.tool_scope(ui, &id, || self.stage_files(ui, vec![path]));
    }
    fn stage_files(&self, ui: &MainWindow, paths: Vec<PathBuf>) {
        {
            let mut state = self.manager.borrow_mut();
            if state.staging {
                if state.pending.len() + paths.len() <= 512 {
                    state.pending.extend(paths);
                } else {
                    ui.set_status("Too many dropped paths; extra selection rejected.".into());
                }
                return;
            }
            if state.busy || state.batch.is_some() {
                ui.set_status("Finish or cancel the current transfer before staging files.".into());
                return;
            }
            state.busy = true;
            state.staging = true;
        }
        ui.set_file_busy(true);
        self.tool_task(
            async move {tokio::task::spawn_blocking(move||stage(paths)).await},
            |client,ui,result| {
                let mut state = client.manager.borrow_mut();
                state.busy = false;
                state.staging = false;
                ui.set_file_busy(false);
                let staged = result.map_err(anyhow::Error::from)
                    .and_then(|items| items)
                    .and_then(|items| add_items(&mut state.staged,items));
                match staged {
                    Ok(()) => {
                        ui.set_local_path(selection_summary(&state.staged).into());
                        ui.set_status("Files staged locally. Review the host, protocol and folder before uploading.".into());
                    }
                    Err(error) => ui.set_status(format!("Could not stage selection. {error}").into()),
                }
                let pending = std::mem::take(&mut state.pending);
                drop(state);
                if !pending.is_empty() {
                    client.stage_files(ui,pending);
                }
            }
        );
    }
    pub(super) fn file_action_inner(&self, ui: &MainWindow, action: &str, arg: &str) {
        if action == "files" {
            {
                let state = self.manager.borrow();
                if state.busy || state.batch.is_some() {
                    if state
                        .host
                        .as_ref()
                        .is_some_and(|host| arg.is_empty() || arg == host.id)
                    {
                        let host = state.host.clone();
                        drop(state);
                        if let Some(host) = host {
                            self.workspace_open_tool(ui, "files", &host);
                        }
                        ui.set_status("Returned to the current file operation. Finish or cancel it before changing host.".into());
                    } else {
                        ui.set_status(
                            "Finish or cancel the current file operation before changing host."
                                .into(),
                        );
                    }
                    return;
                }
            }
            let id = if arg.is_empty() {
                ui.get_selected_host().to_string()
            } else {
                arg.to_owned()
            };
            if id.is_empty() {
                ui.set_sidebar("hosts".into());
                ui.invoke_navigate("destinations".into());
                ui.set_status("Choose a saved host. No connection has been made.".into());
                return;
            }
            let store = self.store.clone();
            self.manager.borrow_mut().busy = true;
            ui.set_file_busy(true);
            self.tool_task(
                async move {
                    let host = store.get_host(&id).await?;
                    let bookmarks = if let Some(host) = host.as_ref() {
                        store.list_bookmarks(host).await?
                    } else {
                        Vec::new()
                    };
                    Ok::<_, anyhow::Error>((host, bookmarks))
                },
                |client, ui, result| {
                    client.manager.borrow_mut().busy = false;
                    ui.set_file_busy(false);
                    match result {
                        Ok((Some(host), bookmarks)) => {
                            ui.set_bookmarks(ModelRc::from(Rc::new(VecModel::from(
                                bookmarks
                                    .into_iter()
                                    .map(Into::into)
                                    .collect::<Vec<slint::SharedString>>(),
                            ))));
                            let mut state = client.manager.borrow_mut();
                            let changed = state.host.as_ref().is_none_or(|h| {
                                h.id != host.id
                                    || h.address != host.address
                                    || h.port != host.port
                                    || h.username != host.username
                            });
                            if changed {
                                state.listed = None;
                                if state.batch.is_some() {
                                    state.staged.clear();
                                    ui.set_local_path("".into());
                                }
                                ui.set_ftp_password("".into());
                                ui.set_file_protocol("SFTP".into());
                                ui.set_remote_path(".".into());
                                ui.set_files(ModelRc::default());
                                state.batch = None;
                                ui.set_overwrite_open(false);
                            }
                            ui.set_file_target(
                                format!("{}@{}:{}", host.username, host.address, host.port).into(),
                            );
                            ui.set_selected_host(host.id.as_str().into());
                            state.host = Some(host.clone());
                            drop(state);
                            client.workspace_open_tool(ui, "files", &host);
                            ui.set_status("Check the host. Go or Refresh connects.".into());
                        }
                        _ => ui.set_status("Select a saved host before opening Files.".into()),
                    }
                },
            );
            return;
        }
        if [
            "save-directory",
            "remove-directory",
            "bookmark-files",
            "bookmark-terminal",
            "terminal-directory",
            "folder-scripts",
        ]
        .contains(&action)
        {
            self.directory_action(ui, action, arg);
            return;
        }
        if action == "clear-staged" && !self.manager.borrow().busy {
            let mut manager = self.manager.borrow_mut();
            manager.staged.clear();
            manager.batch = None;
            ui.set_upload_locked(false);
            ui.set_upload_paused(false);
            ui.set_overwrite_open(false);
            ui.set_local_path("".into());
            ui.set_status("Upload selection cleared".into());
            return;
        }
        if action == "cancel-overwrite" {
            {
                let mut state = self.manager.borrow_mut();
                state.batch = None;
                state.staged.clear();
            }
            ui.set_local_path("".into());
            ui.set_upload_locked(false);
            ui.set_upload_paused(false);
            ui.set_overwrite_open(false);
            ui.set_status(
                "Remaining upload queue cancelled. Completed files remain on the server.".into(),
            );
            return;
        }
        if self.manager.borrow().busy {
            ui.set_status("A file operation is in progress.".into());
            return;
        }
        if self.manager.borrow().batch.is_some()
            && [
                "protocol",
                "refresh-files",
                "parent-folder",
                "open-file",
                "mkdir",
                "download",
            ]
            .contains(&action)
        {
            ui.set_status(
                "Finish or cancel the upload queue before changing destination or protocol.".into(),
            );
            return;
        }
        if ["keep-both", "confirm-overwrite", "skip-overwrite"].contains(&action)
            && !self
                .manager
                .borrow()
                .batch
                .as_ref()
                .is_some_and(|batch| batch.conflict)
        {
            ui.set_status(
                "Queue paused. Cancel it and review the saved host and destination.".into(),
            );
            return;
        }
        if action == "keep-both" {
            let allowed = self.manager.borrow().batch.as_ref().is_some_and(|batch| {
                batch.protocol == "sftp"
                    && batch.remaining.front().is_some_and(|item| !item.directory)
            });
            if allowed {
                ui.set_overwrite_open(false);
                self.next_upload(ui, UploadDecision::KeepBoth);
            }
            return;
        }
        if action == "protocol" && (arg == "SFTP" || arg == "FTP") {
            if arg != ui.get_file_protocol().as_str() {
                ui.set_ftp_password("".into());
                ui.set_file_protocol(arg.into());
                ui.set_files(ModelRc::default());
                ui.set_remote_path(".".into());
                self.manager.borrow_mut().listed = None;
                ui.set_status("Check the saved host port, then choose Go.".into());
            }
            return;
        }
        if action == "confirm-overwrite" {
            ui.set_overwrite_open(false);
            self.next_upload(ui, UploadDecision::Replace);
            return;
        }
        if action == "skip-overwrite" {
            if let Some(batch) = self.manager.borrow_mut().batch.as_mut() {
                batch.remaining.pop_front();
            }
            ui.set_overwrite_open(false);
            self.next_upload(ui, UploadDecision::Continue);
            return;
        }
        if action == "pick-upload" || action == "pick-folder" {
            let folder = action == "pick-folder";
            self.manager.borrow_mut().busy = true;
            ui.set_file_busy(true);
            self.tool_task(
                async move {
                    if folder {
                        rfd::AsyncFileDialog::new()
                            .set_title("Choose a folder to upload")
                            .pick_folder()
                            .await
                            .map(|h| vec![h.path().to_owned()])
                    } else {
                        rfd::AsyncFileDialog::new()
                            .set_title("Choose files to upload")
                            .pick_files()
                            .await
                            .map(|hs| hs.into_iter().map(|h| h.path().to_owned()).collect())
                    }
                },
                |client, ui, paths| {
                    client.manager.borrow_mut().busy = false;
                    ui.set_file_busy(false);
                    if let Some(paths) = paths {
                        client.stage_files(ui, paths);
                    } else {
                        client.check_file_chooser();
                    }
                },
            );
            return;
        }
        if action == "upload" {
            if self.manager.borrow().batch.is_some() {
                self.next_upload(ui, UploadDecision::Continue);
                return;
            }
            let mut state = self.manager.borrow_mut();
            let Some(host) = state.host.clone() else {
                ui.set_status("Open Files for a saved host first.".into());
                return;
            };
            if state.staged.is_empty() {
                ui.set_status("Choose or drop files to stage an upload.".into());
                return;
            }
            state.batch = Some(Batch {
                host,
                protocol: ui.get_file_protocol().to_lowercase(),
                password: if ui.get_file_protocol() == "FTP" {
                    ui.get_ftp_password().to_string()
                } else {
                    String::new()
                },
                destination: ui.get_remote_path().to_string(),
                remaining: state.staged.clone().into(),
                completed: 0,
                copied_path: None,
                conflict: false,
            });
            drop(state);
            ui.set_upload_locked(true);
            ui.set_upload_paused(false);
            self.next_upload(ui, UploadDecision::Continue);
            return;
        }
        let Some(host) = self.manager.borrow().host.clone() else {
            ui.set_status("Open Files for a saved host first.".into());
            return;
        };
        if ["open-file", "download"].contains(&action)
            && self.manager.borrow().listed.as_ref()
                != Some(&(
                    ui.get_remote_path().to_string(),
                    ui.get_file_protocol().to_string(),
                ))
        {
            ui.set_files(ModelRc::default());
            ui.set_status(
                "Path or protocol changed. Go or Refresh before selecting an entry.".into(),
            );
            return;
        }
        let mut path = ui.get_remote_path().to_string();
        let operation = match action {
            "refresh-files" | "refresh-after-upload" => "list",
            "parent-folder" => {
                path = path
                    .trim_end_matches('/')
                    .rsplit_once('/')
                    .map(|(p, _)| if p.is_empty() { "/" } else { p })
                    .unwrap_or(".")
                    .to_owned();
                ui.set_remote_path(path.clone().into());
                "list"
            }
            "mkdir" => {
                let name = ui.get_new_folder().to_string();
                if !name_ok(&name) {
                    ui.set_status("Enter a single valid folder name.".into());
                    return;
                }
                path = join(&path, &name);
                "mkdir"
            }
            "open-file" => {
                let is_dir = ui.get_files().iter().any(|f| f.name == arg && f.directory);
                if !is_dir {
                    ui.set_status("Choose Download beside the file to save it locally.".into());
                    return;
                }
                if !name_ok(arg) {
                    return;
                }
                path = join(&path, arg);
                ui.set_remote_path(path.clone().into());
                "list"
            }
            "download" => {
                if !name_ok(arg) {
                    return;
                }
                path = join(&path, arg);
                "download"
            }
            _ => return,
        }
        .to_owned();
        let protocol = ui.get_file_protocol().to_lowercase();
        let password = if protocol == "ftp" {
            ui.get_ftp_password().to_string()
        } else {
            String::new()
        };
        let engine = self.ssh.clone();
        let filename = arg.to_owned();
        let completion = (action == "refresh-after-upload").then(|| arg.to_owned());
        let downloading = operation == "download";
        self.manager.borrow_mut().busy = true;
        self.manager.borrow_mut().listed = None;
        ui.set_files(ModelRc::default());
        let listed_path = ui.get_remote_path().to_string();
        let listed_protocol = ui.get_file_protocol().to_string();
        ui.set_file_busy(true);
        ui.set_status("File operation in progress…".into());
        self.tool_task(
            async move {
                let destination = if downloading {
                    match rfd::AsyncFileDialog::new()
                        .set_title("Save downloaded file")
                        .set_file_name(filename)
                        .save_file()
                        .await
                    {
                        Some(h) => Some(h.path().to_owned()),
                        None => return Ok(None),
                    }
                } else {
                    None
                };
                let reply = execute(
                    engine,
                    host,
                    protocol,
                    password,
                    operation.clone(),
                    path,
                    None,
                )
                .await?;
                if let Some(destination) = destination {
                    let bytes = STANDARD.decode(reply.data)?;
                    anyhow::ensure!(bytes.len() <= FILE_LIMIT as usize, "Download exceeds limit");
                    tokio::fs::write(destination, bytes).await?;
                    Ok(Some((operation, Vec::new())))
                } else {
                    Ok(Some((operation, reply.entries)))
                }
            },
            move |client, ui, result: anyhow::Result<Option<(String, Vec<crate::files::FileEntry>)>>| {
                client.manager.borrow_mut().busy = false;
                ui.set_file_busy(false);
                match result {
                    Ok(Some((operation, entries))) => {
                        if operation == "list" {
                        client.manager.borrow_mut().listed=Some((listed_path.clone(),listed_protocol.clone()));
                            ui.set_files(ModelRc::from(Rc::new(VecModel::from(
                                entries
                                    .into_iter()
                                    .map(|e| FileRow {
                                        name: e.name.into(),
                                        directory: e.directory,
                                        detail: if e.directory {
                                            "Folder".into()
                                        } else {
                                            format!("{} bytes", e.size).into()
                                        },
                                    })
                                    .collect::<Vec<_>>(),
                            ))));
                        }
                        if let Some(summary) = completion.as_ref() {
                            ui.set_status(format!("{summary} Folder refreshed.").into());
                            return;
                        }
                        ui.set_status(
                            if operation == "download" {
                                "Download saved."
                            } else if operation == "mkdir" {
                                "Folder created. Refresh to view it."
                            } else {
                                "Remote folder loaded."
                            }
                            .into(),
                        );
                    }
                    Ok(None) => {
                        ui.set_status("Download cancelled.".into());
                        client.check_file_chooser();
                    }
                    Err(e) => {
                        let text = client.file_failed(ui, &e);
                        ui.set_status(
                            if completion.is_some() {
                                format!("Upload finished. Could not refresh the folder. {text}")
                            } else {
                                text
                            }
                            .into(),
                        );
                    }
                }
            },
        );
    }
    /// The reason in words that are safe to show. A changed host key also raises
    /// its warning.
    fn file_failed(&self, ui: &MainWindow, error: &anyhow::Error) -> String {
        use crate::files::FileFailure;
        let failure = error.downcast_ref::<FileFailure>();
        if let Some(FileFailure::Ssh(error) | FileFailure::Unfinished(Some(error))) = failure {
            self.ssh_failed(ui, error);
        }
        match failure {
            Some(failure) => failure.to_string(),
            None => format!("File operation failed. {error}"),
        }
    }
    /// Nothing of the current entry was sent. What is left stays selected.
    fn unstart_upload(&self, ui: &MainWindow, reason: &str) {
        let mut state = self.manager.borrow_mut();
        let Some(batch) = state.batch.take() else {
            return;
        };
        state.staged = batch.remaining.into();
        ui.set_upload_locked(false);
        ui.set_upload_paused(false);
        ui.set_local_path(state.selection().into());
        let done = match batch.completed {
            0 => "Nothing was uploaded.".to_owned(),
            count => format!("{count} entries were uploaded before."),
        };
        ui.set_status(format!("{reason} {done} The rest stays selected.").into());
    }
    fn directory_action(&self, ui: &MainWindow, action: &str, arg: &str) {
        let state = self.manager.borrow();
        if state.busy || state.batch.is_some() {
            ui.set_status("Finish or cancel the current file operation first.".into());
            return;
        }
        if ui.get_file_protocol() != "SFTP" {
            ui.set_status(
                "Saved folders and terminal destinations are available with SFTP.".into(),
            );
            return;
        }
        let Some(host) = state.host.clone() else {
            return;
        };
        let path = if matches!(
            action,
            "save-directory" | "terminal-directory" | "folder-scripts"
        ) {
            ui.get_remote_path().to_string()
        } else {
            arg.to_owned()
        };
        if !rs_termix_core::valid_directory(&path) {
            ui.set_status(
                "Enter a folder path of at most 4096 bytes without control characters.".into(),
            );
            return;
        }
        drop(state);
        let store = self.store.clone();
        let action = action.to_owned();
        let requested = action.clone();
        let selected_path = path.clone();
        self.manager.borrow_mut().busy = true;
        ui.set_file_busy(true);
        self.tool_task(
            async move {
                let fresh = store
                    .get_host(&host.id)
                    .await?
                    .ok_or_else(|| anyhow::anyhow!("Host removed"))?;
                anyhow::ensure!(
                    fresh.address == host.address
                        && fresh.username == host.username
                        && fresh.port == host.port,
                    "Host changed"
                );
                let bookmarks = match requested.as_str() {
                    "save-directory" => store.save_bookmark(&host, &path).await?,
                    "remove-directory" => store.remove_bookmark(&host, &path).await?,
                    _ => store.list_bookmarks(&host).await?,
                };
                if requested.starts_with("bookmark-") {
                    anyhow::ensure!(bookmarks.contains(&path), "Saved folder removed");
                }
                Ok::<_, anyhow::Error>((fresh, bookmarks))
            },
            move |client, ui, result| {
                client.manager.borrow_mut().busy = false;
                ui.set_file_busy(false);
                match result {
                    Ok((host, bookmarks)) => {
                        let bookmarks = bookmarks
                            .into_iter()
                            .map(Into::into)
                            .collect::<Vec<slint::SharedString>>();
                        ui.set_bookmarks(ModelRc::from(Rc::new(VecModel::from(bookmarks))));
                        match action.as_str() {
                            "folder-scripts" => client.load_scripts(ui, host, Some(selected_path)),
                            "terminal-directory" | "bookmark-terminal" => {
                                client.connect(ui, host, false, Some(selected_path));
                            }
                            "bookmark-files" => {
                                ui.set_remote_path(selected_path.into());
                                client.file_action(ui, "refresh-files", "");
                            }
                            "save-directory" => {
                                ui.set_bookmarks_open(true);
                                ui.set_status("Folder saved for this SSH destination.".into());
                            }
                            _ => ui.set_status("Saved folder removed.".into()),
                        }
                    }
                    Err(_) => ui.set_status(
                        "Folder action failed. Reopen Files to review the current saved host and folders."
                            .into(),
                    ),
                }
            },
        );
    }
    fn next_upload(&self, ui: &MainWindow, decision: UploadDecision) {
        let mut state = self.manager.borrow_mut();
        if state.busy {
            return;
        }
        let Some(batch) = state.batch.as_ref() else {
            return;
        };
        if ui.get_remote_path().as_str() != batch.destination
            || ui.get_file_protocol().to_lowercase() != batch.protocol
        {
            ui.set_status(
                "Destination changed. Cancel the queue and review the new destination.".into(),
            );
            if let Some(batch) = state.batch.as_mut() {
                batch.conflict = false;
            }
            ui.set_upload_paused(true);
            ui.set_keep_both_allowed(false);
            ui.set_conflict_message("Upload queue paused because the displayed destination changed. Cancel clears remaining entries.".into());
            ui.set_overwrite_open(true);
            return;
        }
        let Some(item) = batch.remaining.front().cloned() else {
            let count = batch.completed;
            let refresh = batch.protocol == "sftp" && count > 0;
            let copied = batch
                .copied_path
                .as_ref()
                .map(|path| format!(" Kept copy: {path}."))
                .unwrap_or_default();
            state.batch = None;
            state.staged.clear();
            ui.set_upload_locked(false);
            ui.set_upload_paused(false);
            ui.set_local_path("".into());
            drop(state);
            let summary = format!("Upload finished with {count} entries transferred.{copied}");
            if refresh {
                self.file_action(ui, "refresh-after-upload", &summary);
            } else {
                ui.set_status(format!("{summary} Refresh to view the folder.").into());
            }
            return;
        };
        let host = batch.host.clone();
        let protocol = batch.protocol.clone();
        let password = batch.password.clone();
        let remote = join(&batch.destination, &item.relative);
        let engine = self.ssh.clone();
        state.busy = true;
        if let Some(batch) = state.batch.as_mut() {
            batch.conflict = false;
        }
        drop(state);
        ui.set_upload_paused(false);
        ui.set_file_busy(true);
        ui.set_status(format!("Uploading {}…", item.relative).into());
        let conflict_path = remote.clone();
        let ftp = protocol == "ftp";
        let keep_allowed = !ftp && !item.directory;
        self.tool_task(
            async move {
                let action = if item.directory {
                    "mkdir"
                } else if matches!(decision, UploadDecision::KeepBoth) && !ftp {
                    "upload_copy"
                } else {
                    "upload"
                };
                let data = if item.directory {
                    String::new()
                } else {
                    tokio::task::spawn_blocking(move || read_staged(item)).await??
                };
                let replace = matches!(decision, UploadDecision::Replace);
                execute(engine, host, protocol, password, action.into(), remote, Some((data, replace))).await
            },
            move |client, ui, result| {
                client.manager.borrow_mut().busy = false;
                ui.set_file_busy(false);
                match result {
                    Ok(reply) => {
                        if let Some(batch) = client.manager.borrow_mut().batch.as_mut() {
                            batch.remaining.pop_front();
                            batch.completed += 1;
                            if let Some(path) = reply.saved_path {
                                batch.copied_path = Some(path);
                            }
                        }
                        client.next_upload(ui, UploadDecision::Continue);
                    }
                    Err(e) if crate::files::is_conflict(&e) => {
                        let warning = if ftp {
                            "FTP may replace an existing file. Allow writing this file?"
                        } else {
                            "This file exists. Keep both saves a numbered copy."
                        };
                        if let Some(batch) = client.manager.borrow_mut().batch.as_mut() {
                            batch.conflict = true;
                        }
                        ui.set_upload_paused(false);
                        ui.set_keep_both_allowed(keep_allowed);
                        ui.set_conflict_message(format!("{}\n{conflict_path}\n{warning}", ui.get_file_target()).into());
                        ui.set_overwrite_open(true);
                    }
                    Err(e) if sign_in_declined(&e) => {
                        let text = client.file_failed(ui, &e);
                        client.unstart_upload(ui, &text);
                    }
                    Err(e) => {
                        let text = client.file_failed(ui, &e);
                        if let Some(batch) = client.manager.borrow_mut().batch.as_mut() {
                            batch.conflict = false;
                        }
                        ui.set_upload_paused(true);
                        ui.set_conflict_message(format!("{text}\nCancel the queue and check for a partial write before retrying.").into());
                        ui.set_overwrite_open(true);
                        ui.set_status("Upload paused. Cancel the queue and review the destination.".into());
                    }
                }
            },
        );
    }
}

impl Manager {
    pub(super) fn in_progress(&self) -> bool {
        self.busy || self.staging || self.batch.is_some()
    }
    pub(super) fn restore(&mut self, host: rs_termix_core::Host) {
        self.host = Some(host);
    }
    pub(super) fn adopt_selection(&mut self, other: &mut Self) -> anyhow::Result<()> {
        add_items(&mut self.staged, other.staged.clone())?;
        other.staged.clear();
        Ok(())
    }
    pub(super) fn selection(&self) -> String {
        if self.staged.is_empty() {
            String::new()
        } else {
            selection_summary(&self.staged)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn staged_tree_preserves_paths_and_rejects_ambiguity() {
        let root = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(uuid::Uuid::new_v4().to_string());
        let folder = root.join("upload");
        fs::create_dir_all(folder.join("empty")).unwrap();
        let file = folder.join("file.bin");
        fs::write(&file, b"file").unwrap();
        let mut items = stage(vec![folder.clone()]).unwrap();
        assert_eq!(
            items
                .iter()
                .map(|i| i.relative.as_str())
                .collect::<Vec<_>>(),
            ["upload", "upload/empty", "upload/file.bin"]
        );
        assert_eq!(
            read_staged(items[2].clone()).unwrap(),
            STANDARD.encode(b"file")
        );
        add_items(&mut items, stage(vec![folder.clone()]).unwrap()).unwrap();
        assert_eq!(items.len(), 3);
        let collision = root.join("other/upload");
        fs::create_dir_all(&collision).unwrap();
        assert!(add_items(&mut items, stage(vec![collision]).unwrap()).is_err());
        fs::write(&file, b"changed").unwrap();
        assert!(read_staged(items[2].clone()).is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&file, folder.join("link")).unwrap();
            assert!(stage(vec![folder]).is_err());
        }
        fs::remove_dir_all(root).unwrap();
    }
}
