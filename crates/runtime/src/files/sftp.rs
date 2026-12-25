//! SFTP version 3 over any pair of byte streams: a channel of the built-in SSH
//! engine, or the pipes of a system OpenSSH process.
use super::*;
use crate::ssh::{SftpStream, SshError};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    process::{Child, ChildStderr, Command},
    sync::watch,
};
/// Only the end of SSH's diagnostics matters, and it must stay bounded.
const STDERR_TAIL: usize = 8192;
/// Data in one read or write request.
const BLOCK: usize = 32768;
struct Session {
    input: Box<dyn AsyncWrite + Send + Unpin>,
    output: Box<dyn AsyncRead + Send + Unpin>,
    id: u32,
    /// A request was sent whose reply was not fully received.
    broken: bool,
    idle: Duration,
    posix_rename: bool,
    fsync: bool,
    /// The temporary file of a replacement, while the server may have it.
    temporary: Option<String>,
}
impl Session {
    fn new(
        input: impl AsyncWrite + Send + Unpin + 'static,
        output: impl AsyncRead + Send + Unpin + 'static,
    ) -> Self {
        Session {
            input: Box::new(input),
            output: Box::new(output),
            id: 0,
            broken: false,
            idle: IDLE,
            posix_rename: false,
            fsync: false,
            temporary: None,
        }
    }
    fn over(child: &mut Child) -> Self {
        Self::new(child.stdin.take().unwrap(), child.stdout.take().unwrap())
    }
    /// Whether a request was sent, which can have changed something. Requests
    /// are numbered only once the server has greeted us.
    fn started(&self) -> bool {
        self.id > 0
    }
}
fn u32b(b: &mut Vec<u8>, n: u32) {
    b.extend(n.to_be_bytes());
}
fn string(b: &mut Vec<u8>, s: &[u8]) {
    u32b(b, s.len() as u32);
    b.extend(s);
}
struct Cursor<'a>(&'a [u8]);
impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> anyhow::Result<&'a [u8]> {
        anyhow::ensure!(self.0.len() >= n, "Truncated packet");
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }
    fn num(&mut self) -> anyhow::Result<u32> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into()?))
    }
    fn string(&mut self) -> anyhow::Result<&'a [u8]> {
        let n = self.num()? as usize;
        self.take(n)
    }
    fn attrs(&mut self) -> anyhow::Result<Attrs> {
        let flags = self.num()?;
        anyhow::ensure!(flags & !0x8000000f == 0, "Unknown attrs");
        let size = if flags & 1 != 0 {
            u64::from_be_bytes(self.take(8)?.try_into()?)
        } else {
            0
        };
        let owner = if flags & 2 != 0 {
            Some((self.num()?, self.num()?))
        } else {
            None
        };
        let mode = if flags & 4 != 0 { self.num()? } else { 0 };
        if flags & 8 != 0 {
            self.take(8)?;
        }
        if flags & 0x80000000 != 0 {
            let n = self.num()?;
            anyhow::ensure!(n <= 128, "Too many attributes");
            for _ in 0..n {
                self.string()?;
                self.string()?;
            }
        }
        Ok(Attrs { size, owner, mode })
    }
}
struct Attrs {
    size: u64,
    owner: Option<(u32, u32)>,
    mode: u32,
}
impl Attrs {
    fn kind(&self) -> u32 {
        self.mode & 0o170000
    }
}
impl Session {
    async fn greet(&mut self) -> anyhow::Result<()> {
        self.send(&[1, 0, 0, 0, 3]).await?;
        let version = self.receive().await?;
        anyhow::ensure!(
            version.len() >= 5 && version[0] == 2 && version[1..5] == [0, 0, 0, 3],
            "SFTP v3 required"
        );
        let mut extensions = Cursor(&version[5..]);
        while !extensions.0.is_empty() {
            let name = extensions.string()?;
            let data = extensions.string()?;
            self.posix_rename |= name == b"posix-rename@openssh.com" && data == b"1";
            self.fsync |= name == b"fsync@openssh.com" && data == b"1";
        }
        Ok(())
    }
    async fn send(&mut self, b: &[u8]) -> anyhow::Result<()> {
        let input = &mut self.input;
        within(self.idle, async {
            input.write_u32(b.len() as u32).await?;
            input.write_all(b).await?;
            input.flush().await
        })
        .await
    }
    async fn receive(&mut self) -> anyhow::Result<Vec<u8>> {
        let n = within(self.idle, self.output.read_u32()).await? as usize;
        anyhow::ensure!((1..=1024 * 1024).contains(&n), "Invalid packet");
        let mut b = vec![0; n];
        within(self.idle, self.output.read_exact(&mut b)).await?;
        Ok(b)
    }
    async fn call(&mut self, kind: u8, body: Vec<u8>) -> anyhow::Result<(u8, Vec<u8>)> {
        anyhow::ensure!(!self.broken, "The SFTP session is out of step");
        // Stays set if this fails, times out or is cancelled before the reply.
        self.broken = true;
        self.id += 1;
        let mut b = vec![kind];
        u32b(&mut b, self.id);
        b.extend(body);
        self.send(&b).await?;
        let b = self.receive().await?;
        anyhow::ensure!(b.len() >= 5, "Invalid reply");
        anyhow::ensure!(
            u32::from_be_bytes(b[1..5].try_into()?) == self.id,
            "Wrong reply"
        );
        self.broken = false;
        Ok((b[0], b[5..].to_vec()))
    }
    async fn path(&mut self, kind: u8, path: &str) -> anyhow::Result<(u8, Vec<u8>)> {
        let mut b = vec![];
        string(&mut b, path.as_bytes());
        self.call(kind, b).await
    }
}
impl Session {
    async fn open(&mut self, path: &str, flags: u32, mode: Option<u32>) -> anyhow::Result<Vec<u8>> {
        let mut b = vec![];
        string(&mut b, path.as_bytes());
        u32b(&mut b, flags);
        match mode {
            Some(mode) => {
                u32b(&mut b, 4);
                u32b(&mut b, mode);
            }
            None => u32b(&mut b, 0),
        }
        let (k, b) = self.call(3, b).await?;
        if k != 102 {
            return Err(refused(k, &b, flags & 2 != 0));
        }
        Ok(Cursor(&b).string()?.to_vec())
    }
    async fn close(&mut self, handle: &[u8], writing: bool) -> anyhow::Result<()> {
        let mut b = vec![];
        string(&mut b, handle);
        let (k, b) = self.call(4, b).await?;
        success(k, &b, writing)
    }
    async fn write(&mut self, handle: &[u8], bytes: &[u8]) -> anyhow::Result<()> {
        self.write_from(handle, &mut &bytes[..]).await
    }
    async fn write_from(
        &mut self,
        handle: &[u8],
        source: &mut (impl AsyncRead + Send + Unpin),
    ) -> anyhow::Result<()> {
        let mut block = vec![0; BLOCK];
        let mut offset = 0;
        loop {
            let mut filled = 0;
            while filled < BLOCK {
                match source.read(&mut block[filled..]).await {
                    Ok(0) => break,
                    Ok(n) => filled += n,
                    Err(_) => {
                        return Err(FileFailure::other("the upload could not be read").into());
                    }
                }
            }
            if filled == 0 {
                return Ok(());
            }
            let mut b = vec![];
            string(&mut b, handle);
            b.extend(u64::to_be_bytes(offset));
            string(&mut b, &block[..filled]);
            let (k, b) = self.call(6, b).await?;
            success(k, &b, true)?;
            offset += filled as u64;
        }
    }
    async fn download(&mut self, path: &str) -> anyhow::Result<Vec<u8>> {
        let mut data = vec![];
        self.read_into(path, &mut data, LIMIT as u64).await?;
        Ok(data)
    }
    async fn read_into(
        &mut self,
        path: &str,
        sink: &mut (impl AsyncWrite + Send + Unpin),
        limit: u64,
    ) -> anyhow::Result<()> {
        let handle = self.open(path, 1, None).await?;
        let mut offset = 0;
        loop {
            let mut b = vec![];
            string(&mut b, &handle);
            b.extend(u64::to_be_bytes(offset));
            u32b(&mut b, BLOCK as u32);
            let (k, b) = self.call(5, b).await?;
            if k == 101 {
                if status(k, &b)? != 1 {
                    return Err(refused(k, &b, false));
                }
                break;
            }
            anyhow::ensure!(k == 103, "Invalid data");
            let chunk = Cursor(&b).string()?;
            anyhow::ensure!(!chunk.is_empty(), "Invalid data");
            offset += chunk.len() as u64;
            anyhow::ensure!(offset <= limit, FileFailure::TooLarge);
            sink.write_all(chunk)
                .await
                .map_err(|_| FileFailure::other("the download could not be stored"))?;
        }
        self.close(&handle, false).await
    }
    async fn extended(
        &mut self,
        name: &str,
        arguments: &[&[u8]],
        writing: bool,
    ) -> anyhow::Result<()> {
        let mut b = vec![];
        string(&mut b, name.as_bytes());
        for argument in arguments {
            string(&mut b, argument);
        }
        let (k, b) = self.call(200, b).await?;
        success(k, &b, writing)
    }
    async fn set_attrs(&mut self, handle: &[u8], flags: u32, values: &[u32]) -> anyhow::Result<()> {
        let mut b = vec![];
        string(&mut b, handle);
        u32b(&mut b, flags);
        for value in values {
            u32b(&mut b, *value);
        }
        let (k, b) = self.call(10, b).await?;
        success(k, &b, false)
    }
    /// Give a new file the owner of the one it replaces.
    async fn adopt(&mut self, handle: &[u8], owner: Option<(u32, u32)>) -> anyhow::Result<()> {
        let Some((uid, gid)) = owner else {
            return Ok(());
        };
        let mut b = vec![];
        string(&mut b, handle);
        let (k, b) = self.call(8, b).await?;
        if k != 105 {
            return Err(refused(k, &b, false));
        }
        if Cursor(&b).attrs()?.owner == owner {
            return Ok(());
        }
        self.set_attrs(handle, 2, &[uid, gid]).await
    }
    /// Whether `error` is the server's own answer on a connection still in step.
    /// After anything else, such as a timeout or a malformed reply, requests may
    /// still be queued on the server and nothing more may be sent.
    fn answered(&self, error: &anyhow::Error) -> bool {
        !self.broken && error.is::<FileFailure>()
    }
    /// Remove a file this session created, closing it first if it is still open.
    /// The server may refuse; an error means the session is no longer usable.
    async fn discard(&mut self, handle: Option<&[u8]>, path: &str) -> anyhow::Result<()> {
        let closed = match handle {
            Some(handle) => self.close(handle, false).await,
            None => Ok(()),
        };
        self.tolerate(closed)?;
        let (k, b) = self.path(13, path).await?;
        self.tolerate(success(k, &b, false))
    }
    fn tolerate(&self, result: anyhow::Result<()>) -> anyhow::Result<()> {
        match result {
            Err(error) if !self.answered(&error) => Err(error),
            _ => Ok(()),
        }
    }
}
fn status(kind: u8, b: &[u8]) -> anyhow::Result<u32> {
    anyhow::ensure!(kind == 101, "Unexpected reply");
    Cursor(b).num()
}
/// Turn an SFTP v3 status reply into a failure. Version 3 servers report a full
/// disk as a plain failure, so `writing` decides what that most likely means.
fn refused(kind: u8, b: &[u8], writing: bool) -> anyhow::Error {
    let code = match status(kind, b) {
        Ok(code) => code,
        Err(error) => return error,
    };
    let mut c = Cursor(&b[4..]);
    let message = c
        .string()
        .map(|text| String::from_utf8_lossy(text).into_owned())
        .unwrap_or_default();
    let lower = message.to_ascii_lowercase();
    match code {
        // Success without the expected result, or a lost connection: the server
        // has not refused anything.
        0 | 6 | 7 => return anyhow::anyhow!("SFTP status {code}: {message}"),
        2 => FileFailure::NotFound,
        3 => FileFailure::PermissionDenied,
        14 | 15 => FileFailure::DiskFull,
        _ if lower.contains("no space") || lower.contains("quota") => FileFailure::DiskFull,
        4 if writing => FileFailure::WriteFailed,
        _ => FileFailure::other(&format!("SFTP status {code}: {message}")),
    }
    .into()
}
fn success(kind: u8, b: &[u8], writing: bool) -> anyhow::Result<()> {
    if status(kind, b)? != 0 {
        return Err(refused(kind, b, writing));
    }
    Ok(())
}
// Preserve the parent prefix verbatim, including relative components and spaces.
fn copy_path(path: &str, number: u32) -> anyhow::Result<String> {
    anyhow::ensure!(rs_termix_core::valid_directory(path), "Invalid destination");
    let split = path.rfind('/').map_or(0, |index| index + 1);
    let (parent, name) = path.split_at(split);
    anyhow::ensure!(
        !name.is_empty() && name != "." && name != "..",
        "Invalid filename"
    );
    let extension = name.rfind('.').filter(|index| *index > 0);
    let (stem, suffix) = name.split_at(extension.unwrap_or(name.len()));
    let candidate = format!("{parent}{stem} ({number}){suffix}");
    anyhow::ensure!(candidate.len() <= 4096, "Destination too long");
    Ok(candidate)
}
async fn available_copy(s: &mut Session, path: &str) -> anyhow::Result<String> {
    for number in 2..=101 {
        let candidate = copy_path(path, number)?;
        let (kind, body) = s.path(7, &candidate).await?; // LSTAT includes symlinks.
        if kind == 105 {
            Cursor(&body).attrs()?;
            continue;
        }
        if status(kind, &body)? != 2 {
            return Err(refused(kind, &body, false));
        }
        return Ok(candidate);
    }
    anyhow::bail!("No available copy name")
}
/// Replace a regular file by writing a sibling and renaming it over the original,
/// so a failure leaves the original intact. Without `posix-rename`, or where the
/// server refuses to let a new file stand in for the old one (read-only original,
/// directory not writable, owner or mode that cannot be kept, a mount point),
/// write in place. Opening the original truncates it, so that needs a definite
/// refusal: any timeout or protocol error ends the operation instead.
async fn replace(
    s: &mut Session,
    path: &str,
    bytes: &[u8],
    original: &Attrs,
) -> anyhow::Result<()> {
    if s.posix_rename && original.mode & 0o222 != 0 {
        let split = path.rfind('/').map_or(0, |index| index + 1);
        let temporary = format!(
            "{}.rs-termix-{}.part",
            &path[..split],
            uuid::Uuid::new_v4().simple()
        );
        // From the request on: its answer may never arrive.
        s.temporary = Some(temporary.clone());
        match s.open(&temporary, 2 | 8 | 32, Some(0o600)).await {
            Ok(handle) => {
                let mut open = true;
                let result =
                    publish(s, &handle, &mut open, &temporary, path, bytes, original).await;
                let handle = open.then_some(&handle[..]);
                match result {
                    Ok(true) => {
                        s.temporary = None;
                        return Ok(());
                    }
                    Ok(false) => s.discard(handle, &temporary).await?,
                    Err(error) => {
                        // Forgotten only if the server answered that too.
                        if s.answered(&error) && s.discard(handle, &temporary).await.is_ok() {
                            s.temporary = None;
                        }
                        return Err(error);
                    }
                }
            }
            // It was not created.
            Err(e) if s.answered(&e) => match e.downcast_ref() {
                Some(FileFailure::PermissionDenied) => {}
                refusal => {
                    s.temporary = None;
                    return Err(match refusal {
                        Some(FileFailure::WriteFailed) => FileFailure::TemporaryFailed.into(),
                        _ => e,
                    });
                }
            },
            Err(e) => return Err(e),
        }
        s.temporary = None;
    }
    // WRITE | TRUNC
    let handle = s.open(path, 2 | 16, None).await?;
    s.write(&handle, bytes).await?;
    s.close(&handle, true).await
}
/// Fill the temporary file and rename it over the original. `Ok(false)` means the
/// server definitely refused a step that writing in place does not need. Failing
/// to store the data is an error, because it would fail in place too. `open` is
/// cleared once the handle has been given up.
async fn publish(
    s: &mut Session,
    handle: &[u8],
    open: &mut bool,
    temporary: &str,
    path: &str,
    bytes: &[u8],
    original: &Attrs,
) -> anyhow::Result<bool> {
    let adopted = s.adopt(handle, original.owner).await;
    if !permitted(s, adopted)? {
        return Ok(false);
    }
    s.write(handle, bytes).await?;
    // After the data: writing and changing owner both clear set-id bits.
    let moded = s.set_attrs(handle, 4, &[original.mode & 0o7777]).await;
    if !permitted(s, moded)? {
        return Ok(false);
    }
    if s.fsync {
        s.extended("fsync@openssh.com", &[handle], true).await?;
    }
    *open = false;
    s.close(handle, true).await?;
    let renamed = s
        .extended(
            "posix-rename@openssh.com",
            &[temporary.as_bytes(), path.as_bytes()],
            false,
        )
        .await;
    permitted(s, renamed)
}
fn permitted(s: &Session, result: anyhow::Result<()>) -> anyhow::Result<bool> {
    match result {
        Ok(()) => Ok(true),
        Err(e) if s.answered(&e) && e.downcast_ref() != Some(&FileFailure::DiskFull) => Ok(false),
        Err(e) => Err(e),
    }
}
/// Run the request on a channel of the built-in engine, whose session ends with
/// the request.
pub(super) async fn run_builtin(
    stream: SftpStream,
    req: &FileRequest,
    bytes: &[u8],
) -> Result<FileReply, Failed> {
    let mut s = Session::new(stream.input, stream.output);
    let error = match within(CEILING, operate(&mut s, req, bytes)).await {
        Ok(reply) => return Ok(reply),
        Err(error) => error,
    };
    let (started, leftover) = (s.started(), s.temporary.take());
    drop(s);
    if !error.is::<std::io::Error>() {
        return Err(Failed {
            error,
            ended: false,
            leftover,
        });
    }
    let reason = lost(stream.closed).await;
    if reason.is_none() {
        log::warn!("sftp session ended early: {error}");
    }
    let failure = match reason {
        reason if started && !req.reading() => FileFailure::Unfinished(reason),
        Some(reason) => FileFailure::Ssh(reason),
        None if started => FileFailure::other("the SFTP session ended unexpectedly"),
        None => FileFailure::other(
            "the server ended the SFTP session. Check that SFTP is enabled for this user",
        ),
    };
    Err(Failed {
        error: failure.into(),
        ended: true,
        leftover,
    })
}
pub(super) struct Failed {
    pub(super) error: anyhow::Error,
    /// The byte streams ended before the request was answered.
    pub(super) ended: bool,
    /// A temporary file that may still be on the server, whatever the error is.
    pub(super) leftover: Option<String>,
}
/// Why the connection of the channel is gone. None if only the channel ended.
/// That can be known just before the connection is marked as closed.
async fn lost(mut closed: watch::Receiver<Option<SshError>>) -> Option<SshError> {
    tokio::time::timeout(Duration::from_secs(1), closed.wait_for(Option::is_some))
        .await
        .ok()?
        .map_or(Some(SshError::Closed), |reason| reason.clone())
}
/// Delete one file in a session of its own.
pub(super) async fn remove(stream: SftpStream, path: &str) -> anyhow::Result<()> {
    let mut s = Session::new(stream.input, stream.output);
    s.greet().await?;
    let (k, b) = s.path(13, path).await?;
    match success(k, &b, false) {
        // It had been renamed or was never created.
        Err(e) if e.downcast_ref() == Some(&FileFailure::NotFound) => Ok(()),
        result => result,
    }
}
/// The fallback engine: one system OpenSSH process for each request.
pub(super) async fn run(
    host: &rs_termix_core::Host,
    req: &FileRequest,
    bytes: &[u8],
    identity: Option<&crate::identity::Identity>,
) -> anyhow::Result<FileReply> {
    #[cfg(windows)]
    let binary = r"C:\Windows\System32\OpenSSH\ssh.exe";
    #[cfg(not(windows))]
    let binary = "/usr/bin/ssh";
    let mut cmd = Command::new(binary);
    cmd.env_clear();
    for key in [
        "HOME",
        "USERPROFILE",
        "SSH_AUTH_SOCK",
        "SystemRoot",
        "WINDIR",
    ] {
        if let Some(v) = std::env::var_os(key) {
            cmd.env(key, v);
        }
    }
    cmd.args(crate::identity::flags(identity));
    cmd.args([
        "-F",
        "none",
        "-o",
        "BatchMode=yes",
        "-o",
        "StrictHostKeyChecking=yes",
        "-o",
        "ForwardAgent=no",
        "-o",
        "ClearAllForwardings=yes",
        "-o",
        "PermitLocalCommand=no",
        "-o",
        "ConnectTimeout=10",
        "-o",
        "ServerAliveInterval=10",
        "-o",
        "ServerAliveCountMax=2",
        "-p",
        &host.port.to_string(),
        "-l",
        &host.username,
        "-s",
        "--",
        &host.address,
        "sftp",
    ]);
    cmd.stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
    let mut child = cmd
        .spawn()
        .map_err(|_| FileFailure::other("the OpenSSH client could not be started"))?;
    let stderr = child.stderr.take().unwrap();
    let session = Session::over(&mut child);
    converse(child, session, stderr, req, bytes).await
}
/// Run the request and, if the connection itself failed, explain it from SSH's
/// exit status and diagnostics.
async fn converse(
    mut child: Child,
    mut s: Session,
    stderr: ChildStderr,
    req: &FileRequest,
    bytes: &[u8],
) -> anyhow::Result<FileReply> {
    // Drain concurrently so a chatty server can never block SSH on a full pipe.
    let diagnostics = tokio::spawn(tail(stderr));
    let error = match operate(&mut s, req, bytes).await {
        Ok(reply) => {
            child.kill().await?;
            return Ok(reply);
        }
        Err(error) => error,
    };
    // A broken pipe means SSH is exiting; give it a moment to say why.
    let ended = error.is::<std::io::Error>();
    let grace = if ended { 5 } else { 0 };
    let exit = tokio::time::timeout(Duration::from_secs(grace), child.wait()).await;
    if ended && s.started() && !req.reading() {
        // 255 is SSH's own failure, which after the greeting is a lost
        // connection. Any other status is the remote server's.
        let lost = matches!(exit, Ok(Ok(exit)) if exit.code() == Some(255));
        return Err(FileFailure::Unfinished(lost.then_some(SshError::Closed)).into());
    }
    let Ok(Ok(exit)) = exit else {
        return Err(error);
    };
    if exit.success() {
        return Err(error);
    }
    let text = tokio::time::timeout(Duration::from_secs(1), diagnostics)
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default();
    Err(FileFailure::from_ssh(exit.code(), &text).into())
}
async fn tail(mut stderr: ChildStderr) -> String {
    let mut kept = Vec::new();
    let mut chunk = [0; 1024];
    let mut cut = false;
    while let Ok(n @ 1..) = stderr.read(&mut chunk).await {
        kept.extend_from_slice(&chunk[..n]);
        if kept.len() > STDERR_TAIL {
            kept.drain(..kept.len() - STDERR_TAIL);
            cut = true;
        }
    }
    let text = String::from_utf8_lossy(&kept);
    // Half a line could hide the word that marks the rest of it as sensitive.
    match text.split_once('\n') {
        Some((_, rest)) if cut => rest.to_owned(),
        _ if cut => String::new(),
        _ => text.into_owned(),
    }
}
async fn operate(s: &mut Session, req: &FileRequest, bytes: &[u8]) -> anyhow::Result<FileReply> {
    s.greet().await?;
    let mut reply = FileReply::default();
    match req.action.as_str() {
        "mkdir" => {
            let mut b = vec![];
            string(&mut b, req.path.as_bytes());
            u32b(&mut b, 0);
            let (k, b) = s.call(14, b).await?;
            if let Err(error) = success(k, &b, false) {
                // LSTAT: never merge a dropped directory into a remote symlink.
                let (k, b) = s.path(7, &req.path).await?;
                if k != 105 || Cursor(&b).attrs()?.kind() != 0o040000 {
                    return Err(error);
                }
            }
        }
        "list" => {
            let (k, b) = s.path(11, &req.path).await?;
            if k != 102 {
                return Err(refused(k, &b, false));
            }
            let handle = Cursor(&b).string()?.to_vec();
            loop {
                let mut b = vec![];
                string(&mut b, &handle);
                let (k, b) = s.call(12, b).await?;
                if k == 101 {
                    if status(k, &b)? != 1 {
                        return Err(refused(k, &b, false));
                    }
                    break;
                }
                anyhow::ensure!(k == 104, "Invalid listing");
                let mut c = Cursor(&b);
                let count = c.num()?;
                anyhow::ensure!(
                    count <= 10000 && reply.entries.len() + count as usize <= 10000,
                    "Directory has more than 10000 entries"
                );
                // An endless run of empty replies would never finish.
                anyhow::ensure!(count > 0, "Invalid listing");
                for _ in 0..count {
                    let name = String::from_utf8(c.string()?.to_vec())?;
                    c.string()?;
                    let attrs = c.attrs()?;
                    let size = attrs.size;
                    let directory = attrs.kind() == 0o040000;
                    if name != "." && name != ".." {
                        anyhow::ensure!(
                            name.len() <= 4096
                                && !name.contains('/')
                                && !name.chars().any(char::is_control),
                            "Invalid filename"
                        );
                        reply.entries.push(FileEntry {
                            name,
                            directory,
                            size,
                        });
                    }
                }
            }
            let mut b = vec![];
            string(&mut b, &handle);
            let (k, b) = s.call(4, b).await?;
            success(k, &b, false)?;
        }
        "upload" | "upload_copy" | "download" => {
            let copy = req.action == "upload_copy";
            let upload = req.action != "download";
            anyhow::ensure!(!copy || !req.replace, "Invalid copy request");
            let copy_destination = if copy {
                Some(available_copy(s, &req.path).await?)
            } else {
                None
            };
            let destination = copy_destination.as_deref().unwrap_or(&req.path);
            let mut replaced = None;
            if upload && !copy {
                let (k, b) = s.path(7, &req.path).await?;
                if k == 105 {
                    let attrs = Cursor(&b).attrs()?;
                    anyhow::ensure!(
                        attrs.kind() == 0o100000,
                        "Only regular files can be replaced"
                    );
                    if !req.replace {
                        return Err(Conflict.into());
                    }
                    replaced = Some(attrs);
                } else if req.replace || status(k, &b)? != 2 {
                    return Err(refused(k, &b, false));
                }
            }
            if let Some(original) = replaced {
                replace(s, destination, bytes, &original).await?;
            } else if upload {
                // WRITE | CREAT | EXCL: the file is ours, so a partial one is removed.
                let handle = s.open(destination, 2 | 8 | 32, None).await?;
                let written = s.write(&handle, bytes).await;
                let open = written.is_err().then_some(&handle[..]);
                let result = match written {
                    Ok(()) => s.close(&handle, true).await,
                    error => error,
                };
                if let Err(error) = result {
                    if s.answered(&error) {
                        let _ = s.discard(open, destination).await;
                    }
                    return Err(error);
                }
            } else {
                reply.data = STANDARD.encode(s.download(destination).await?);
            }
            reply.saved_path = copy_destination;
        }
        _ => unreachable!(),
    }
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn copy_names_preserve_parent_and_extension() {
        for (source, expected) in [
            ("notes.txt", "notes (2).txt"),
            ("./parent//notes.txt", "./parent//notes (2).txt"),
            ("/雪 space/.env", "/雪 space/.env (2)"),
            ("foo.tar.gz", "foo.tar (2).gz"),
            ("quote'\"", "quote'\" (2)"),
        ] {
            assert_eq!(copy_path(source, 2).unwrap(), expected);
        }
        assert_eq!(copy_path("notes.txt", 3).unwrap(), "notes (3).txt");
        for invalid in ["", "/", "dir/", ".", "..", "dir/..", "x\n"] {
            assert!(copy_path(invalid, 2).is_err());
        }
        assert!(copy_path(&"x".repeat(4096), 2).is_err());
    }
    fn request(action: &str, path: String) -> FileRequest {
        FileRequest {
            host_id: "synthetic".into(),
            address: "127.0.0.1".into(),
            port: 22,
            username: "test".into(),
            protocol: "sftp".into(),
            password: String::new(),
            action: action.into(),
            path,
            data: String::new(),
            replace: false,
        }
    }
    /// A shell script standing in for SSH.
    #[cfg(unix)]
    fn fake(script: &str) -> (Child, Session, ChildStderr) {
        let mut child = Command::new("/bin/sh")
            .args(["-c", script])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let stderr = child.stderr.take().unwrap();
        let session = Session::over(&mut child);
        (child, session, stderr)
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn failed_ssh_is_explained_from_its_exit_and_stderr() {
        let (child, s, stderr) = fake(
            "yes banner | head -c 100000 >&2; echo 'Host key verification failed.' >&2; exit 255",
        );
        let error = converse(child, s, stderr, &request("list", ".".into()), b"")
            .await
            .err()
            .unwrap();
        assert_eq!(error.downcast_ref(), Some(&FileFailure::HostKeyUnknown));
    }
    /// Greets like a server and ends as soon as the first request arrives.
    #[cfg(unix)]
    async fn ended_after_the_greeting(action: &str, end: &str) -> FileFailure {
        let script = format!(
            "head -c 9 >/dev/null; printf '\\000\\000\\000\\005\\002\\000\\000\\000\\003'; head -c 4 >/dev/null; {end}"
        );
        let (child, s, stderr) = fake(&script);
        let mut req = request(action, "/d/notes".into());
        req.replace = action == "upload";
        let result = converse(child, s, stderr, &req, b"new").await;
        shown(result.err().unwrap()).downcast().unwrap()
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn an_interrupted_change_over_system_ssh_may_be_incomplete() {
        let lost = "echo 'Timeout, server example.test not responding.' >&2; exit 255";
        for action in ["mkdir", "upload"] {
            for (end, reason) in [
                (lost, Some(SshError::Closed)),
                // The remote SFTP server itself.
                ("exit 1", None),
                ("exit 0", None),
            ] {
                let error = ended_after_the_greeting(action, end).await;
                assert_eq!(error, FileFailure::Unfinished(reason), "{action} {end}");
                let shown = error.to_string();
                assert!(
                    shown.ends_with(
                        "The change may be incomplete. Check the destination before retrying."
                    ),
                    "{shown}"
                );
            }
        }
        // Reading changes nothing, and keeps the client's explanation.
        let error = ended_after_the_greeting("list", lost).await;
        assert_eq!(error, FileFailure::Timeout);
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn silent_server_times_out() {
        let (child, mut s, stderr) = fake("exec sleep 30");
        s.idle = Duration::from_millis(100);
        let error = converse(child, s, stderr, &request("list", ".".into()), b"")
            .await
            .err()
            .unwrap();
        assert_eq!(error.downcast_ref(), Some(&FileFailure::Timeout));
    }
    #[test]
    fn status_replies_are_typed() {
        let reply = |code: u32, message: &str| {
            let mut b = code.to_be_bytes().to_vec();
            string(&mut b, message.as_bytes());
            b
        };
        for (code, message, writing, expected) in [
            (2, "No such file", false, FileFailure::NotFound),
            (3, "Permission denied", false, FileFailure::PermissionDenied),
            (4, "Failure", true, FileFailure::WriteFailed),
            (4, "No space left on device", true, FileFailure::DiskFull),
            (15, "", true, FileFailure::DiskFull),
            (
                4,
                "Failure",
                false,
                FileFailure::Other("SFTP status 4: Failure".into()),
            ),
        ] {
            let error = refused(101, &reply(code, message), writing);
            assert_eq!(error.downcast_ref(), Some(&expected));
        }
    }
    #[derive(Clone, Copy, Debug)]
    enum Answer {
        Status(u32),
        /// Reply only after the client has given up, then carry on reading.
        Late,
        WrongId,
        WrongKind,
    }
    /// Quiet time that counts as a stall, well above scheduling noise.
    const STALL: Duration = Duration::from_millis(400);
    /// An SFTP server that keeps no files. It owns new files as another user than
    /// the original's, records every request and answers those named in `special`.
    async fn serve(
        stream: tokio::io::DuplexStream,
        special: Vec<(&'static str, Answer)>,
    ) -> Vec<String> {
        let (mut input, mut output) = tokio::io::split(stream);
        let mut log = vec![];
        while let Ok(n) = input.read_u32().await {
            let mut packet = vec![0; n as usize];
            input.read_exact(&mut packet).await.unwrap();
            let mut reply = vec![];
            if packet[0] == 1 {
                reply.extend([2, 0, 0, 0, 3]);
                for name in ["posix-rename@openssh.com", "fsync@openssh.com"] {
                    string(&mut reply, name.as_bytes());
                    string(&mut reply, b"1");
                }
            } else {
                let mut c = Cursor(&packet[5..]);
                let subject = String::from_utf8_lossy(c.string().unwrap()).into_owned();
                let subject = if subject.ends_with(".part") {
                    "part".to_owned()
                } else {
                    subject
                };
                let entry = match packet[0] {
                    3 => format!("open {subject} {}", c.num().unwrap()),
                    4 => "close".into(),
                    6 => "write".into(),
                    7 => "lstat".into(),
                    8 => "fstat".into(),
                    10 => format!("setstat {}", c.num().unwrap()),
                    13 => format!("remove {subject}"),
                    200 => subject.split('@').next().unwrap().to_owned(),
                    kind => panic!("unexpected request {kind}"),
                };
                let answer = special
                    .iter()
                    .find(|(name, _)| *name == entry)
                    .map(|(_, answer)| *answer);
                let mut id = packet[1..5].to_vec();
                let mut kind = 101;
                let mut body = vec![0; 4];
                match (answer, packet[0]) {
                    (Some(Answer::Status(code)), _) => {
                        body = code.to_be_bytes().to_vec();
                        string(&mut body, b"refused");
                    }
                    (Some(Answer::WrongKind), _) => kind = 104,
                    (_, 3) => {
                        kind = 102;
                        body.clear();
                        string(&mut body, b"handle");
                    }
                    (_, 7 | 8) => {
                        kind = 105;
                        body.clear();
                        let owner = if packet[0] == 7 { 1000 } else { 0 };
                        for value in [2 | 4, owner, owner, 0o100644] {
                            u32b(&mut body, value);
                        }
                    }
                    _ => {}
                }
                match answer {
                    Some(Answer::Late) => tokio::time::sleep(STALL * 2).await,
                    Some(Answer::WrongId) => id = vec![255; 4],
                    _ => {}
                }
                log.push(entry);
                reply.push(kind);
                reply.extend(id);
                reply.extend(body);
            }
            let mut framed = vec![];
            string(&mut framed, &reply);
            // The client may have gone while requests are still queued.
            let _ = output.write_all(&framed).await;
        }
        log
    }
    async fn upload(
        replace: bool,
        special: Vec<(&'static str, Answer)>,
    ) -> (Result<(), String>, Vec<String>) {
        let (client, server) = tokio::io::duplex(1 << 20);
        let server = tokio::spawn(serve(server, special));
        let (output, input) = tokio::io::split(client);
        let mut s = Session::new(input, output);
        s.idle = STALL;
        let mut req = request("upload", "/d/original".into());
        req.replace = replace;
        let result = operate(&mut s, &req, b"new").await;
        drop(s);
        let result = result.map(drop).map_err(|e| e.to_string());
        (result, server.await.unwrap())
    }
    #[tokio::test]
    async fn a_temporary_file_is_handed_back_unless_the_server_settled_it() {
        for (special, expected) in [
            // Refused, and removed or refused again: nothing is left to try.
            (vec![("write", Answer::Status(4))], false),
            (
                vec![
                    ("write", Answer::Status(4)),
                    ("remove part", Answer::Status(3)),
                ],
                false,
            ),
            // Never created.
            (vec![("open part 42", Answer::Status(4))], false),
            (vec![("open part 42", Answer::Status(14))], false),
            // No usable answer.
            (vec![("open part 42", Answer::WrongId)], true),
            (vec![("write", Answer::WrongId)], true),
            (
                vec![
                    ("write", Answer::Status(4)),
                    ("remove part", Answer::WrongId),
                ],
                true,
            ),
        ] {
            let (client, server) = tokio::io::duplex(1 << 20);
            let server = tokio::spawn(serve(server, special.clone()));
            let (output, input) = tokio::io::split(client);
            let (_alive, closed) = watch::channel(None);
            let stream = SftpStream {
                input: Box::new(input),
                output: Box::new(output),
                closed,
            };
            let mut req = request("upload", "/d/original".into());
            req.replace = true;
            let failed = run_builtin(stream, &req, b"new").await.err().unwrap();
            assert!(!failed.ended, "{special:?}");
            let leftover = failed.leftover;
            assert_eq!(leftover.is_some(), expected, "{special:?}");
            assert!(leftover.is_none_or(|path| path.starts_with("/d/.rs-termix-")));
            server.await.unwrap();
        }
    }
    const TRUNCATE: &str = "open /d/original 18";
    #[tokio::test]
    async fn original_is_never_opened_after_a_stall_or_protocol_error() {
        let mut runs = vec![];
        for answer in [
            Answer::Late,
            Answer::WrongId,
            Answer::WrongKind,
            Answer::Status(0),
            Answer::Status(7),
        ] {
            for step in [
                "open part 42",
                "fstat",
                "setstat 2",
                "write",
                "setstat 4",
                "fsync",
                "close",
                "posix-rename",
                "remove part",
            ] {
                // Status 0 is what these steps expect.
                let expected = !matches!(step, "open part 42" | "fstat");
                if matches!(answer, Answer::Status(0)) && expected {
                    continue;
                }
                let mut special = vec![(step, answer)];
                if step == "remove part" {
                    // A genuine refusal selects the fallback, then cleanup goes wrong.
                    special.push(("setstat 2", Answer::Status(3)));
                }
                runs.push((step, answer, tokio::spawn(upload(true, special))));
            }
        }
        for (step, answer, run) in runs {
            let (result, log) = run.await.unwrap();
            assert!(result.is_err(), "{step} {answer:?}");
            assert_eq!(log.last().unwrap(), step, "{answer:?} {log:?}");
            assert!(!log.iter().any(|entry| entry == TRUNCATE), "{log:?}");
        }
    }
    #[tokio::test]
    async fn refused_metadata_or_rename_falls_back_after_cleaning_up() {
        for (step, code) in [
            ("fstat", 8),
            ("setstat 2", 3),
            ("setstat 2", 4),
            ("setstat 4", 3),
            ("posix-rename", 4),
        ] {
            for removal in [0, 3] {
                let (result, log) = upload(
                    true,
                    vec![
                        (step, Answer::Status(code)),
                        ("remove part", Answer::Status(removal)),
                    ],
                )
                .await;
                assert_eq!(result, Ok(()), "{step}");
                assert_eq!(
                    log[log.len() - 4..],
                    ["remove part", TRUNCATE, "write", "close"],
                    "{step}"
                );
                // Never removed while open, and never closed twice.
                assert_eq!(log.iter().filter(|entry| *entry == "close").count(), 2);
            }
        }
        let (result, log) = upload(true, vec![("open part 42", Answer::Status(3))]).await;
        assert_eq!(result, Ok(()));
        assert_eq!(log[2..], [TRUNCATE, "write", "close"]);
    }
    #[tokio::test]
    async fn unexplained_refusal_of_the_temporary_file_says_so() {
        let (result, log) = upload(true, vec![("open part 42", Answer::Status(4))]).await;
        assert_eq!(result, Err(FileFailure::TemporaryFailed.to_string()));
        assert_eq!(log.last().unwrap(), "open part 42");
    }
    #[tokio::test]
    async fn failure_to_store_data_removes_the_partial_file() {
        for (step, code) in [("write", 4), ("fsync", 4), ("close", 4), ("setstat 4", 15)] {
            let (result, log) = upload(true, vec![(step, Answer::Status(code))]).await;
            assert!(result.unwrap_err().contains("disk"), "{step}");
            assert_eq!(log[log.len() - 2..], ["close", "remove part"], "{step}");
            assert!(!log.iter().any(|entry| entry == TRUNCATE), "{log:?}");
        }
    }
    #[tokio::test]
    async fn failed_new_upload_is_removed_only_while_in_step() {
        let missing = ("lstat", Answer::Status(2));
        for step in ["write", "close"] {
            let (result, log) = upload(false, vec![missing, (step, Answer::Status(4))]).await;
            assert!(result.is_err());
            assert_eq!(log[log.len() - 2..], ["close", "remove /d/original"]);
            let (result, log) = upload(false, vec![missing, (step, Answer::Late)]).await;
            assert_eq!(result, Err(FileFailure::Timeout.to_string()));
            assert_eq!(log.last().unwrap(), step);
        }
    }
    async fn local(req: &FileRequest, bytes: &[u8]) -> anyhow::Result<FileReply> {
        let mut child = Command::new("/usr/libexec/openssh/sftp-server")
            .env_clear()
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        operate(&mut Session::over(&mut child), req, bytes).await
    }
    #[tokio::test]
    async fn files_local_sftp_roundtrip_and_exclusive_create() {
        // No SSH process, user configuration, real credentials or network connection.
        if !std::path::Path::new("/usr/libexec/openssh/sftp-server").is_file() {
            return;
        }
        let root = std::env::temp_dir().join(format!("rs-termix-sftp-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let mut req = request("mkdir", root.join("folder").to_string_lossy().into());
        local(&req, b"").await.unwrap();
        local(&req, b"").await.unwrap();
        req.path = root.join("folder/hello").to_string_lossy().into();
        req.action = "upload".into();
        local(&req, b"hello").await.unwrap();
        assert!(is_conflict(&local(&req, b"bad").await.err().unwrap()));
        req.action = "upload_copy".into();
        let saved = local(&req, b"copy").await.unwrap().saved_path.unwrap();
        assert_eq!(saved, root.join("folder/hello (2)").to_string_lossy());
        assert_eq!(std::fs::read(&saved).unwrap(), b"copy");
        let saved = local(&req, b"next").await.unwrap().saved_path.unwrap();
        assert_eq!(saved, root.join("folder/hello (3)").to_string_lossy());
        std::fs::remove_file(root.join("folder/hello (2)")).unwrap();
        std::fs::remove_file(root.join("folder/hello (3)")).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root.join("folder/hello"), root.join("folder/hello (2)"))
                .unwrap();
            let saved = local(&req, b"symlink skipped")
                .await
                .unwrap()
                .saved_path
                .unwrap();
            assert_eq!(saved, root.join("folder/hello (3)").to_string_lossy());
            assert_eq!(std::fs::read(root.join("folder/hello")).unwrap(), b"hello");
            std::fs::remove_file(root.join("folder/hello (2)")).unwrap();
            std::fs::remove_file(root.join("folder/hello (3)")).unwrap();
        }
        for number in 2..=101 {
            std::fs::write(root.join(format!("folder/hello ({number})")), b"occupied").unwrap();
        }
        assert!(local(&req, b"no room").await.is_err());
        assert!(!root.join("folder/hello (102)").exists());
        for number in 2..=101 {
            let path = root.join(format!("folder/hello ({number})"));
            assert_eq!(std::fs::read(&path).unwrap(), b"occupied");
            std::fs::remove_file(path).unwrap();
        }
        req.action = "download".into();
        assert_eq!(
            STANDARD
                .decode(local(&req, b"").await.unwrap().data)
                .unwrap(),
            b"hello"
        );
        req.action = "upload".into();
        req.replace = true;
        #[cfg(unix)]
        {
            use std::os::unix::fs::{MetadataExt, PermissionsExt};
            let target = root.join("folder/hello");
            std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o751)).unwrap();
            let before = std::fs::metadata(&target).unwrap().ino();
            local(&req, b"replacement").await.unwrap();
            let after = std::fs::metadata(&target).unwrap();
            assert_ne!(after.ino(), before, "renamed over, not rewritten");
            assert_eq!(after.permissions().mode() & 0o7777, 0o751);
        }
        local(&req, b"replacement").await.unwrap();
        assert_eq!(std::fs::read_dir(root.join("folder")).unwrap().count(), 1);
        req.action = "list".into();
        req.path = root.join("folder").to_string_lossy().into();
        let result = local(&req, b"").await.unwrap();
        assert_eq!(result.entries.len(), 1);
        assert_eq!(result.entries[0].name, "hello");
        assert_eq!(result.entries[0].size, 11);
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root.join("folder/hello"), root.join("shortcut")).unwrap();
            req.path = root.join("shortcut").to_string_lossy().into();
            req.action = "upload".into();
            assert!(local(&req, b"unexpected").await.is_err());
            assert_eq!(
                std::fs::read(root.join("folder/hello")).unwrap(),
                b"replacement"
            );
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}
