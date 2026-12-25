//! One runtime per database: a lock, and a private channel that raises the window of the
//! process that holds it. The channel takes one message and gives no other control.
use sha2::{Digest, Sha256};
use std::{
    fs::{File, OpenOptions, TryLockError},
    io::{self, ErrorKind},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    sync::mpsc,
    task::JoinHandle,
    time::{Instant, sleep, timeout, timeout_at},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Role {
    Desktop,
    Serve,
}

/// Why this process must not start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Held {
    /// A desktop has the database and showed its window.
    Raised,
    /// A web server has it.
    Serving,
    /// Somebody has it but gave no valid answer. A web server does not ask.
    Unresponsive,
}
impl Held {
    /// What the second process says before it exits with 1. None: the window was shown, so
    /// it exits with 0.
    pub(crate) fn message(self, role: Role) -> Option<&'static str> {
        match (role, self) {
            (Role::Serve, _) => Some(
                "rs-termix is already running with this database. Close it, or choose another file with --db.",
            ),
            (Role::Desktop, Self::Raised) => None,
            (Role::Desktop, Self::Serving) => Some(
                "rs-termix is already running as a web server with this database. Stop it first.",
            ),
            (Role::Desktop, Self::Unresponsive) => {
                Some("rs-termix is already running but does not respond.")
            }
        }
    }
}

/// For the holder's answer. Also how long a holder may take to end.
const WAIT: Duration = Duration::from_secs(3);
/// For one message, so that a silent peer does not block the next one.
const MESSAGE: Duration = Duration::from_millis(500);
const LIMIT: usize = 1024;

/// The lock. The system releases it when the process ends, however it ends.
pub(crate) struct Instance {
    // Dropped in this order: the channel goes before the lock.
    raises: mpsc::Receiver<Option<String>>,
    channel: Option<Channel>,
    _lock: File,
}
impl Instance {
    /// Waits until another start wants the window shown, and returns its activation token.
    /// Safe to cancel.
    pub(crate) async fn raised(&mut self) -> Option<String> {
        match self.raises.recv().await {
            Some(token) => token,
            // No channel.
            None => std::future::pending().await,
        }
    }

    /// There is no window to show any more, but this process still uses the database. A new
    /// start waits for the lock.
    pub(crate) fn close(&mut self) {
        self.channel = None;
    }
}
struct Channel {
    task: JoinHandle<()>,
    #[cfg(unix)]
    socket: PathBuf,
}
impl Drop for Channel {
    fn drop(&mut self) {
        self.task.abort();
        #[cfg(unix)]
        let _ = std::fs::remove_file(&self.socket);
    }
}

/// Lock this database, or ask its holder to show itself. The outer error means that the
/// lock file cannot be created. The folder of the database must exist.
pub(crate) async fn acquire(db: &Path, role: Role) -> io::Result<Result<Instance, Held>> {
    let token = std::env::var("XDG_ACTIVATION_TOKEN").ok();
    acquire_in(db, role, system::folder(), token.as_deref(), WAIT).await
}

async fn acquire_in(
    db: &Path,
    role: Role,
    folder: Option<PathBuf>,
    token: Option<&str>,
    wait: Duration,
) -> io::Result<Result<Instance, Held>> {
    let path = resolve(db)?;
    let hash = hash(&path);
    let mut name = path.into_os_string();
    name.push(".lock");
    let lock = private_file(Path::new(&name))?;
    let deadline = Instant::now() + wait;
    loop {
        match lock.try_lock() {
            Ok(()) => break,
            Err(TryLockError::Error(error)) => return Err(error),
            Err(TryLockError::WouldBlock) => (),
        }
        if role == Role::Serve {
            return Ok(Err(Held::Unresponsive));
        }
        // The holder may still be starting, or just ending.
        let answer = timeout_at(deadline, async {
            let stream = system::connect(folder.as_deref()?, &hash).await?;
            ask(stream, token).await
        });
        if let Ok(Some(held)) = answer.await {
            return Ok(Err(held));
        }
        if Instant::now() >= deadline {
            return Ok(Err(Held::Unresponsive));
        }
        sleep(Duration::from_millis(50)).await;
    }
    let (send, raises) = mpsc::channel(4);
    let channel = folder.and_then(|folder| system::listen(&folder, &hash, role, send).ok());
    if channel.is_none() {
        log::warn!("no private channel: a second start cannot show this window");
    }
    Ok(Ok(Instance {
        raises,
        channel,
        _lock: lock,
    }))
}

/// `HASH`: identifies the database in names of files and pipes.
pub(crate) fn database_hash(db: &Path) -> io::Result<String> {
    resolve(db).map(|path| hash(&path))
}
fn hash(path: &Path) -> String {
    let digest = Sha256::digest(path.as_os_str().as_encoded_bytes());
    format!("{digest:x}")[..32].to_owned()
}

/// The same result before and after the database file is created.
fn resolve(db: &Path) -> io::Result<PathBuf> {
    let mut path = db.to_owned();
    for _ in 0..16 {
        match path.canonicalize() {
            Err(error) if error.kind() == ErrorKind::NotFound => (),
            result => return result,
        }
        let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
        let parent = parent.unwrap_or(Path::new(".")).canonicalize()?;
        let full = parent.join(path.file_name().ok_or(ErrorKind::InvalidInput)?);
        // A link to a file that does not exist yet.
        match std::fs::read_link(&full) {
            Ok(target) => path = parent.join(target),
            Err(_) => return Ok(full),
        }
    }
    Err(ErrorKind::InvalidInput.into())
}

/// Empty, only for this user, and never through a link.
fn private_file(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    system::no_link(&mut options);
    let file = options.open(path)?;
    if !system::plain(&file.metadata()?) {
        return Err(ErrorKind::InvalidInput.into());
    }
    Ok(file)
}

// ---- The message. ----

async fn line(stream: impl AsyncRead + Unpin) -> Option<String> {
    let mut bytes = Vec::new();
    let mut reader = BufReader::new(stream.take(LIMIT as u64));
    reader.read_until(b'\n', &mut bytes).await.ok()?;
    String::from_utf8(bytes)
        .ok()?
        .strip_suffix('\n')
        .map(str::to_owned)
}
fn valid_token(token: &str) -> bool {
    (1..=LIMIT - 7).contains(&token.len()) && token.bytes().all(|b| b.is_ascii_graphic())
}
/// Some if this is the one message: the activation token, if there is one.
fn parse(line: &str) -> Option<Option<String>> {
    match line.strip_prefix("raise")? {
        "" => Some(None),
        rest => rest
            .strip_prefix(' ')
            .filter(|token| valid_token(token))
            .map(|token| Some(token.to_owned())),
    }
}
async fn answer(
    mut stream: impl AsyncRead + AsyncWrite + Unpin,
    role: Role,
    raises: &mpsc::Sender<Option<String>>,
) {
    let exchange = async {
        let token = parse(&line(&mut stream).await?)?;
        let reply: &[u8] = match role {
            Role::Serve => b"serving\n",
            Role::Desktop => {
                // Full: the window is about to be shown anyway.
                if let Err(mpsc::error::TrySendError::Closed(_)) = raises.try_send(token) {
                    return None;
                }
                b"raised\n"
            }
        };
        stream.write_all(reply).await.ok()?;
        stream.flush().await.ok()?;
        // Until the peer has read it, or a pipe would discard the reply.
        let _ = stream.read(&mut [0]).await;
        Some(())
    };
    let _ = timeout(MESSAGE, exchange).await;
}
async fn ask(mut stream: impl AsyncRead + AsyncWrite + Unpin, token: Option<&str>) -> Option<Held> {
    let message = match token.filter(|token| valid_token(token)) {
        Some(token) => format!("raise {token}\n"),
        None => "raise\n".into(),
    };
    stream.write_all(message.as_bytes()).await.ok()?;
    stream.flush().await.ok()?;
    match line(&mut stream).await?.as_str() {
        "raised" => Some(Held::Raised),
        "serving" => Some(Held::Serving),
        _ => None,
    }
}

// ---- The channel. Both sides check that the other is the same user. ----

#[cfg(unix)]
mod system {
    use super::*;
    use std::{
        fs::{DirBuilder, Metadata, Permissions},
        os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    };
    use tokio::net::{UnixListener, UnixStream};

    #[cfg(target_os = "macos")]
    const NO_FOLLOW: i32 = libc::O_NOFOLLOW;
    #[cfg(not(target_os = "macos"))]
    const NO_FOLLOW: i32 = rustix::fs::OFlags::NOFOLLOW.bits() as i32;

    fn user() -> u32 {
        #[cfg(target_os = "macos")]
        // SAFETY: takes no arguments.
        return unsafe { libc::geteuid() };
        #[cfg(not(target_os = "macos"))]
        rustix::process::geteuid().as_raw()
    }

    /// The private folder that the system gives this user. Never `/tmp`.
    pub(super) fn folder() -> Option<PathBuf> {
        #[cfg(target_os = "macos")]
        {
            use std::os::unix::ffi::OsStringExt;
            let mut buffer = vec![0u8; 1024];
            // SAFETY: the buffer is writable for the length that is given.
            let size = unsafe {
                libc::confstr(
                    libc::_CS_DARWIN_USER_TEMP_DIR,
                    buffer.as_mut_ptr().cast(),
                    buffer.len(),
                )
            };
            if size < 2 || size > buffer.len() {
                return None;
            }
            buffer.truncate(size - 1);
            Some(std::ffi::OsString::from_vec(buffer).into())
        }
        #[cfg(not(target_os = "macos"))]
        std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    }
    pub(super) fn no_link(options: &mut OpenOptions) {
        options.mode(0o600).custom_flags(NO_FOLLOW);
    }
    pub(super) fn plain(metadata: &Metadata) -> bool {
        metadata.is_file()
    }

    fn private_folder(folder: &Path) -> io::Result<PathBuf> {
        let own = std::fs::metadata(folder)?;
        let path = folder.join("rs-termix");
        if own.uid() == user() {
            match DirBuilder::new().mode(0o700).create(&path) {
                Err(error) if error.kind() != ErrorKind::AlreadyExists => return Err(error),
                _ => (),
            }
        }
        let metadata = std::fs::symlink_metadata(&path)?;
        let private = metadata.is_dir() && metadata.mode() & 0o077 == 0;
        if private && own.uid() == user() && metadata.uid() == user() {
            Ok(path)
        } else {
            Err(ErrorKind::PermissionDenied.into())
        }
    }
    fn same_user(stream: &UnixStream) -> bool {
        stream.peer_cred().is_ok_and(|peer| peer.uid() == user())
    }

    pub(super) async fn connect(folder: &Path, hash: &str) -> Option<UnixStream> {
        let socket = private_folder(folder).ok()?.join(format!("{hash}.sock"));
        let stream = UnixStream::connect(socket).await.ok()?;
        same_user(&stream).then_some(stream)
    }
    /// Only with the lock held: a socket that is already there belongs to a dead process.
    pub(super) fn listen(
        folder: &Path,
        hash: &str,
        role: Role,
        raises: mpsc::Sender<Option<String>>,
    ) -> io::Result<Channel> {
        let socket = private_folder(folder)?.join(format!("{hash}.sock"));
        match std::fs::symlink_metadata(&socket) {
            Ok(old) if old.file_type().is_socket() => std::fs::remove_file(&socket)?,
            Ok(_) => return Err(ErrorKind::AlreadyExists.into()),
            Err(_) => (),
        }
        let listener = UnixListener::bind(&socket)?;
        std::fs::set_permissions(&socket, Permissions::from_mode(0o600))?;
        let task = tokio::spawn(async move {
            loop {
                match listener.accept().await {
                    Ok((stream, _)) if same_user(&stream) => answer(stream, role, &raises).await,
                    Ok(_) => (),
                    // For example no free file descriptor.
                    Err(_) => sleep(MESSAGE).await,
                }
            }
        });
        Ok(Channel { task, socket })
    }
}

#[cfg(windows)]
mod system {
    use super::*;
    use std::{
        fs::Metadata,
        os::windows::{
            fs::{MetadataExt, OpenOptionsExt},
            io::{AsRawHandle, RawHandle},
        },
    };
    use tokio::net::windows::named_pipe::{
        ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
    };
    use windows_sys::Win32::{
        Foundation::{CloseHandle, ERROR_PIPE_BUSY, HANDLE, LocalFree},
        Security::{
            Authorization::{
                ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
            },
            EqualSid, GetTokenInformation, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
        },
        Storage::FileSystem::{FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT},
        System::{
            Pipes::{GetNamedPipeClientProcessId, GetNamedPipeServerProcessId},
            Threading::{
                GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
            },
        },
        UI::WindowsAndMessaging::AllowSetForegroundWindow,
    };

    /// Pipes have a folder of their own.
    pub(super) fn folder() -> Option<PathBuf> {
        Some(r"\\.\pipe".into())
    }
    pub(super) fn no_link(options: &mut OpenOptions) {
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    pub(super) fn plain(metadata: &Metadata) -> bool {
        metadata.is_file() && metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
    }

    struct Handle(HANDLE);
    impl Drop for Handle {
        fn drop(&mut self) {
            // SAFETY: owned and open.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
    /// The `TOKEN_USER` of a process, aligned for its pointer.
    fn user(process: HANDLE) -> Option<Vec<usize>> {
        let mut token = std::ptr::null_mut();
        // SAFETY: an open process and a writable pointer.
        if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } == 0 {
            return None;
        }
        let token = Handle(token);
        let mut size = 0;
        // SAFETY: asks only for the size.
        unsafe {
            GetTokenInformation(token.0, TokenUser, std::ptr::null_mut(), 0, &mut size);
        }
        let mut buffer = vec![0usize; (size as usize).div_ceil(size_of::<usize>())];
        // SAFETY: the buffer has at least the size that is given.
        let read = unsafe {
            GetTokenInformation(
                token.0,
                TokenUser,
                buffer.as_mut_ptr().cast(),
                size,
                &mut size,
            )
        };
        (read != 0 && size as usize >= size_of::<TOKEN_USER>()).then_some(buffer)
    }
    fn same_user(pid: u32) -> bool {
        // SAFETY: takes numbers and returns a handle or null.
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if process.is_null() {
            return false;
        }
        let process = Handle(process);
        // SAFETY: the current process needs no handle of its own.
        let (Some(a), Some(b)) = (user(process.0), user(unsafe { GetCurrentProcess() })) else {
            return false;
        };
        // SAFETY: both buffers start with a `TOKEN_USER` that points into them.
        unsafe {
            EqualSid(
                (*a.as_ptr().cast::<TOKEN_USER>()).User.Sid,
                (*b.as_ptr().cast::<TOKEN_USER>()).User.Sid,
            ) != 0
        }
    }
    type PeerId = unsafe extern "system" fn(HANDLE, *mut u32) -> i32;
    fn peer(pipe: RawHandle, get: PeerId) -> Option<u32> {
        let mut pid = 0;
        // SAFETY: an open pipe and a writable number.
        (unsafe { get(pipe.cast(), &mut pid) } != 0 && same_user(pid)).then_some(pid)
    }

    fn name(folder: &Path, hash: &str) -> PathBuf {
        folder.join(format!("rs-termix-{hash}"))
    }
    pub(super) async fn connect(folder: &Path, hash: &str) -> Option<NamedPipeClient> {
        let name = name(folder, hash);
        let pipe = loop {
            match ClientOptions::new().open(&name) {
                Err(error) if error.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => {
                    sleep(Duration::from_millis(50)).await;
                }
                result => break result.ok()?,
            }
        };
        let pid = peer(pipe.as_raw_handle(), GetNamedPipeServerProcessId)?;
        // The user started this process, so it may hand on the right to come to the front.
        // SAFETY: takes a number.
        unsafe {
            AllowSetForegroundWindow(pid);
        }
        Some(pipe)
    }

    /// For the owner only, and never from the network.
    fn pipe(name: &Path, first: bool) -> io::Result<NamedPipeServer> {
        let text = "D:P(D;;GA;;;NU)(A;;GA;;;OW)\0";
        let text: Vec<u16> = text.encode_utf16().collect();
        let mut descriptor = std::ptr::null_mut();
        // SAFETY: a terminated string and a writable pointer.
        let made = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                text.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                std::ptr::null_mut(),
            )
        };
        if made == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut security = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        // SAFETY: the structure and its descriptor live until the call returns.
        let pipe = unsafe {
            ServerOptions::new()
                .first_pipe_instance(first)
                .reject_remote_clients(true)
                .create_with_security_attributes_raw(name, (&raw mut security).cast())
        };
        // SAFETY: allocated above, and freed once.
        unsafe {
            LocalFree(descriptor);
        }
        pipe
    }
    pub(super) fn listen(
        folder: &Path,
        hash: &str,
        role: Role,
        raises: mpsc::Sender<Option<String>>,
    ) -> io::Result<Channel> {
        let name = name(folder, hash);
        let mut server = pipe(&name, true)?;
        let task = tokio::spawn(async move {
            loop {
                let connected = server.connect().await.is_ok();
                // The next one exists before this one ends, so nobody else gets the name.
                let next = loop {
                    match pipe(&name, false) {
                        Ok(next) => break next,
                        Err(_) => sleep(MESSAGE).await,
                    }
                };
                let stream = std::mem::replace(&mut server, next);
                if connected && peer(stream.as_raw_handle(), GetNamedPipeClientProcessId).is_some()
                {
                    answer(stream, role, &raises).await;
                }
            }
        });
        Ok(Channel { task })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    const SHORT: Duration = Duration::from_millis(300);
    fn held(result: io::Result<Result<Instance, Held>>) -> Option<Held> {
        result.unwrap().err()
    }

    #[test]
    fn only_one_message_is_known() {
        assert_eq!(parse("raise"), Some(None));
        assert_eq!(parse("raise a-token_1"), Some(Some("a-token_1".into())));
        for text in [
            "",
            "raised",
            "raise ",
            "raise a b",
            "raise \u{7}",
            "quit",
            "Raise",
        ] {
            assert_eq!(parse(text), None, "{text}");
        }
        assert_eq!(parse(&format!("raise {}", "a".repeat(LIMIT))), None);
    }

    #[test]
    fn each_second_start_has_its_text() {
        let text = |role, held: Held| held.message(role).unwrap_or_default();
        assert_eq!(text(Role::Desktop, Held::Raised), "");
        assert!(text(Role::Desktop, Held::Serving).contains("web server"));
        assert!(text(Role::Desktop, Held::Unresponsive).contains("does not respond"));
        for held in [Held::Raised, Held::Serving, Held::Unresponsive] {
            assert!(text(Role::Serve, held).contains("--db"));
        }
    }

    #[cfg(unix)]
    mod unix {
        use super::*;
        use std::{
            io::{BufRead, Write},
            os::unix::fs::{PermissionsExt, symlink},
        };

        fn mode(path: &Path) -> u32 {
            let metadata = std::fs::symlink_metadata(path).unwrap();
            metadata.permissions().mode() & 0o777
        }

        #[tokio::test]
        async fn a_second_desktop_raises_the_first() {
            let folder = tempfile::tempdir().unwrap();
            let db = folder.path().join("catalog.db");
            let run = Some(folder.path().to_owned());
            // The first start has no database file yet.
            let first = acquire_in(&db, Role::Desktop, run.clone(), None, WAIT).await;
            let mut first = first.unwrap().expect("free");
            let hash = database_hash(&db).unwrap();
            assert_eq!(hash.len(), 32);
            let socket = folder.path().join(format!("rs-termix/{hash}.sock"));
            assert_eq!(mode(&socket), 0o600);
            assert_eq!(mode(socket.parent().unwrap()), 0o700);
            let lock = folder.path().join("catalog.db.lock");
            assert_eq!(mode(&lock), 0o600);
            assert_eq!(std::fs::read(&lock).unwrap(), b"");

            std::fs::write(&db, "").unwrap();
            let link = folder.path().join("link.db");
            symlink(&db, &link).unwrap();
            for (path, token) in [
                (&db, Some("token-1")),
                (&link, None),
                (&db, Some("bad one")),
            ] {
                let second = acquire_in(path, Role::Desktop, run.clone(), token, WAIT).await;
                assert_eq!(held(second), Some(Held::Raised));
                let expected = token.filter(|t| !t.contains(' '));
                assert_eq!(first.raised().await.as_deref(), expected);
            }
            // A web server never raises a window.
            let serve = acquire_in(&db, Role::Serve, run.clone(), None, WAIT).await;
            assert!(held(serve).is_some());
            assert!(timeout(SHORT, first.raised()).await.is_err());

            drop(first);
            assert!(!socket.exists() && lock.exists());
            let next = acquire_in(&db, Role::Serve, run.clone(), None, WAIT).await;
            let next = next.unwrap().expect("free again");
            let second = acquire_in(&db, Role::Desktop, run, None, WAIT).await;
            assert_eq!(held(second), Some(Held::Serving));
            drop(next);
        }

        #[tokio::test]
        async fn garbage_and_silence_do_not_stop_the_channel() {
            let folder = tempfile::tempdir().unwrap();
            let db = folder.path().join("catalog.db");
            let run = Some(folder.path().to_owned());
            let first = acquire_in(&db, Role::Desktop, run.clone(), None, WAIT).await;
            let mut first = first.unwrap().unwrap();
            let hash = database_hash(&db).unwrap();
            let socket = folder.path().join(format!("rs-termix/{hash}.sock"));
            let long = vec![b'a'; 3 * LIMIT];
            for bytes in [&b"quit\n"[..], b"\xff\xfe\n", b"raise\0\n", b"", &long] {
                let mut stream = tokio::net::UnixStream::connect(&socket).await.unwrap();
                let _ = stream.write_all(bytes).await;
                let _ = stream.shutdown().await;
                let mut reply = Vec::new();
                let _ = timeout(WAIT, stream.read_to_end(&mut reply)).await.unwrap();
                assert!(reply.is_empty());
            }
            // One that says nothing and stays.
            let _silent = tokio::net::UnixStream::connect(&socket).await.unwrap();
            assert!(
                timeout(Duration::from_millis(20), first.raised())
                    .await
                    .is_err()
            );
            let second = acquire_in(&db, Role::Desktop, run, None, WAIT).await;
            assert_eq!(held(second), Some(Held::Raised));
        }

        #[tokio::test]
        async fn without_a_private_folder_there_is_only_the_lock() {
            let folder = tempfile::tempdir().unwrap();
            let db = folder.path().join("catalog.db");
            let open = folder.path().join("open");
            std::fs::create_dir_all(open.join("rs-termix")).unwrap();
            let all = std::fs::Permissions::from_mode(0o755);
            std::fs::set_permissions(open.join("rs-termix"), all).unwrap();
            let linked = folder.path().join("linked");
            std::fs::create_dir(&linked).unwrap();
            symlink(folder.path(), linked.join("rs-termix")).unwrap();
            // `/` belongs to somebody else.
            for run in [None, Some(open), Some(linked), Some("/".into())] {
                let first = acquire_in(&db, Role::Desktop, run.clone(), None, SHORT).await;
                let first = first.unwrap().expect("free");
                assert!(first.channel.is_none(), "{run:?}");
                let second = acquire_in(&db, Role::Desktop, run, None, SHORT).await;
                assert_eq!(held(second), Some(Held::Unresponsive));
            }
        }

        #[tokio::test]
        async fn a_start_while_the_first_one_ends_waits_for_the_lock() {
            let folder = tempfile::tempdir().unwrap();
            let db = folder.path().join("catalog.db");
            let run = Some(folder.path().to_owned());
            let first = acquire_in(&db, Role::Desktop, run.clone(), None, SHORT).await;
            let mut first = first.unwrap().expect("free");
            first.close();
            // Nobody says that a window was shown.
            let second = acquire_in(&db, Role::Desktop, run.clone(), None, SHORT).await;
            assert_eq!(held(second), Some(Held::Unresponsive));
            let end = async {
                sleep(SHORT).await;
                drop(first);
            };
            let (third, ()) = tokio::join!(acquire_in(&db, Role::Desktop, run, None, WAIT), end);
            assert_eq!(held(third), None);
        }

        #[tokio::test]
        async fn a_wrong_answer_counts_as_none() {
            let folder = tempfile::tempdir().unwrap();
            let db = folder.path().join("catalog.db");
            let run = folder.path().to_owned();
            let first = acquire_in(&db, Role::Desktop, None, None, SHORT).await;
            let _first = first.unwrap().unwrap();
            let private = std::fs::Permissions::from_mode(0o700);
            std::fs::create_dir(run.join("rs-termix")).unwrap();
            std::fs::set_permissions(run.join("rs-termix"), private).unwrap();
            let socket = run.join(format!("rs-termix/{}.sock", database_hash(&db).unwrap()));
            let listener = tokio::net::UnixListener::bind(socket).unwrap();
            tokio::spawn(async move {
                while let Ok((mut stream, _)) = listener.accept().await {
                    let _ = stream.write_all(b"run /bin/sh\n").await;
                }
            });
            let second = acquire_in(&db, Role::Desktop, Some(run), None, SHORT).await;
            assert_eq!(held(second), Some(Held::Unresponsive));
        }

        #[tokio::test]
        async fn names_and_lock_files_do_not_follow_surprises() {
            let folder = tempfile::tempdir().unwrap();
            let real = folder.path().join("real");
            std::fs::create_dir(&real).unwrap();
            // A link to a file that comes later gives the same name before and after.
            let link = folder.path().join("link.db");
            symlink("real/catalog.db", &link).unwrap();
            let before = database_hash(&link).unwrap();
            std::fs::write(real.join("catalog.db"), "").unwrap();
            assert_eq!(database_hash(&link).unwrap(), before);
            assert_eq!(
                database_hash(&real.join("../real/catalog.db")).unwrap(),
                before
            );
            // Links in a circle, no folder and no name.
            symlink("b", folder.path().join("a")).unwrap();
            symlink("a", folder.path().join("b")).unwrap();
            for path in ["a", "missing/catalog.db", ".."] {
                let path = folder.path().join(path);
                assert!(path.ends_with("..") || database_hash(&path).is_err());
            }

            let target = folder.path().join("target");
            std::fs::write(&target, "kept").unwrap();
            symlink(&target, real.join("catalog.db.lock")).unwrap();
            let result = acquire_in(&link, Role::Serve, None, None, SHORT).await;
            assert!(result.is_err());
            assert_eq!(std::fs::read(&target).unwrap(), b"kept");
        }

        const HOLDER: &str = "RS_TERMIX_TEST_INSTANCE";
        #[tokio::test]
        #[ignore = "Started by a_killed_holder_frees_the_lock"]
        async fn holder() {
            let folder = PathBuf::from(std::env::var_os(HOLDER).expect("started by its test"));
            let db = folder.join("catalog.db");
            let first = acquire_in(&db, Role::Desktop, Some(folder), None, SHORT).await;
            let _first = first.unwrap().expect("free");
            println!("\nholding");
            std::io::stdout().flush().unwrap();
            sleep(Duration::from_secs(60)).await;
        }
        #[tokio::test]
        async fn a_killed_holder_frees_the_lock() {
            let folder = tempfile::tempdir().unwrap();
            let db = folder.path().join("catalog.db");
            let run = Some(folder.path().to_owned());
            let mut child = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "instance::tests::unix::holder", "--ignored"])
                .arg("--nocapture")
                .env(HOLDER, folder.path())
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            let output = std::io::BufReader::new(child.stdout.take().unwrap());
            assert!(output.lines().map_while(Result::ok).any(|l| l == "holding"));
            let second = acquire_in(&db, Role::Desktop, run.clone(), None, WAIT).await;
            assert_eq!(held(second), Some(Held::Raised));
            // SIGKILL
            child.kill().unwrap();
            child.wait().unwrap();
            // It left its socket behind.
            let next = acquire_in(&db, Role::Desktop, run.clone(), None, WAIT).await;
            let mut next = next.unwrap().expect("free");
            let second = acquire_in(&db, Role::Desktop, run, Some("t"), WAIT).await;
            assert_eq!(held(second), Some(Held::Raised));
            assert_eq!(next.raised().await.as_deref(), Some("t"));
        }
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn a_second_desktop_raises_the_first() {
        let folder = tempfile::tempdir().unwrap();
        let db = folder.path().join("catalog.db");
        let first = acquire(&db, Role::Desktop).await;
        let mut first = first.unwrap().expect("free");
        for _ in 0..3 {
            assert_eq!(held(acquire(&db, Role::Desktop).await), Some(Held::Raised));
            first.raised().await;
        }
        drop(first);
        assert!(acquire(&db, Role::Serve).await.unwrap().is_ok());
    }
}
