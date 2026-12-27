//! FTP and explicit FTPS. The control connection carries one operation at a time
//! and opens a data connection for each listing and transfer.

use super::{
    remote::{Call, Remote, Rows},
    tls::Pins,
    *,
};
use std::{
    future::poll_fn,
    io,
    net::SocketAddr,
    pin::Pin,
    sync::{
        Arc, Mutex as Lock,
        atomic::{AtomicBool, Ordering},
    },
    task::Poll,
};
use tokio::{
    io::{
        AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt,
        BufReader,
    },
    net::TcpStream,
    sync::{Mutex, MutexGuard},
    time::timeout,
};
use tokio_rustls::rustls::RootCertStore;
use zeroize::Zeroizing;

mod listing;
use listing::Row;

const BLOCK: usize = 32 * 1024;
/// Longest line of a reply, long enough for the facts and name of one file.
const LINE: usize = 8 * 1024;
/// Most lines and bytes of one reply. Banners can be long.
const REPLY_LINES: usize = 512;
const REPLY: usize = 64 * 1024;
/// Longest path, as elsewhere in Files.
const PATH: usize = 4096;
/// Most rows read from one folder. The caller has a lower limit of its own.
const ROWS: usize = 200_000;
/// Rows handed over together.
const BATCH: usize = 500;
/// Links per listing whose target is looked up. Each one costs a round trip.
const LINKS: usize = 50;
/// How long a server may take to explain a broken data connection.
const EXPLAIN: Duration = Duration::from_secs(10);
/// How long to wait for the server's end of a finished upload.
const DRAIN: Duration = Duration::from_secs(5);

const BAD_PATH: &str = "FTP cannot address this name.";
const NO_CHMOD: &str = "This FTP server does not support changing permissions.";
const NO_CHMOD_LINK: &str = "FTP cannot change the permissions of a link.";
const UNPLACED: &str =
    "FTP could not check that this folder is no link, so its permissions were not changed.";
const LINK_TARGET: &str = "The destination is a link. Replace the file that it points to instead.";
const MODE_LOST: &str =
    "The server cannot keep the restricted permissions of this file, so it was not replaced.";

const BAD_LOGIN: &str =
    "FTP cannot send a username or password that contains a line break or a zero character.";
const UNLISTED: &str = "The server does not show what this item is, so its permissions were not changed. It may be a link.";
const UNSEEN: &str = "The server does not show what this item is, so it was not replaced. It may be a link or a folder. Choose another name.";
const FORMAT: &str = "This server lists folders in an unknown format.";
const UNCLEAR: &str =
    "The server does not say whether this item exists already. Nothing was replaced.";

/// What a row of a listing was made from.
enum Raw<'a> {
    /// The name exactly as the server wrote it.
    Name(&'a str),
    /// A whole line that was not understood.
    Line(&'a str),
}
type Each<'a> = &'a mut (dyn FnMut(Raw<'_>, Entry) -> Result<()> + Send);
type Sink<'a> = &'a mut (dyn FnMut(Vec<Entry>) -> Result<()> + Send);

/// Where and how to sign in.
#[derive(Clone)]
pub(crate) struct Login {
    pub address: String,
    pub port: u16,
    pub username: String,
    pub password: Zeroizing<String>,
    pub protocol: Protocol,
}
impl Login {
    /// True: ask the user before connecting, because the password and all files
    /// cross the network in clear. `accepted` is the stored `plain_accepted` of
    /// exactly this address and port.
    pub(crate) fn needs_consent(&self, accepted: bool) -> bool {
        self.protocol == Protocol::Ftp && !accepted
    }
}
impl std::fmt::Debug for Login {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Login")
            .field("address", &self.address)
            .field("port", &self.port)
            .field("protocol", &self.protocol)
            .finish_non_exhaustive()
    }
}

pub(super) fn lost() -> FileFailure {
    FileFailure::other("The FTP connection was closed.")
}
/// One network step: it must make progress within `IDLE`.
async fn within<T>(step: impl Future<Output = io::Result<T>>) -> Result<T> {
    timeout(IDLE, step)
        .await
        .map_err(|_| FileFailure::Timeout)?
        .map_err(|_| lost())
}
/// A failure of the caller's source or sink. It may carry its own reason.
fn local(error: io::Error, text: &str) -> FileFailure {
    error
        .downcast::<FileFailure>()
        .unwrap_or_else(|_| FileFailure::other(text))
}

fn refused(code: u16, text: &str) -> FileFailure {
    let lower = text.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| lower.contains(word));
    match code {
        332 | 530 => FileFailure::LoginRejected,
        452 | 552 => FileFailure::DiskFull,
        400..=599 if has(&["cross-device", "cross device"]) => FileFailure::CrossDevice,
        450 | 550 | 553 if has(&["denied", "permission", "not permitted"]) => {
            FileFailure::PermissionDenied
        }
        450 | 550 | 553
            if has(&[
                "no such",
                "not found",
                "not exist",
                "doesn't exist",
                "cannot find",
            ]) =>
        {
            FileFailure::NotFound
        }
        450 | 550 | 553 if has(&["not empty"]) => FileFailure::NotEmpty,
        450 | 521 | 550 | 553 if has(&["already exist", "file exists"]) => FileFailure::Exists,
        _ => FileFailure::other(&format!("FTP server replied {}", text.trim_end())),
    }
}
/// Classify a refused login. Servers that insist on TLS use the same codes as for
/// a wrong password, so only the wording tells them apart.
fn refused_login(code: u16, text: &str, username: &str) -> FileFailure {
    let lower = text.replace(username, "").to_ascii_lowercase();
    if ["tls", "ssl", "encrypt"].iter().any(|w| lower.contains(w)) {
        FileFailure::EncryptionRequired
    } else {
        refused(code, text)
    }
}
async fn connect(address: impl tokio::net::ToSocketAddrs) -> Result<TcpStream> {
    // Resolve separately: lookup errors have no portable kind to recognize.
    let addresses: Vec<_> = timeout(IDLE, tokio::net::lookup_host(address))
        .await
        .map_err(|_| FileFailure::Timeout)?
        .map_err(|_| FileFailure::Dns)?
        .collect();
    let stream = timeout(IDLE, TcpStream::connect(&addresses[..]))
        .await
        .map_err(|_| FileFailure::Timeout)?
        .map_err(|error| FileFailure::from_connect(&error))?;
    // Only a delay is lost if this fails.
    let _ = stream.set_nodelay(true);
    Ok(stream)
}

/// Every operation but `resolve` takes an absolute path without dot segments and
/// without empty ones: `/home//` would address the folder itself.
fn valid(path: &str) -> Result<()> {
    let odd = path != "/"
        && path
            .split('/')
            .skip(1)
            .any(|part| matches!(part, "" | "." | ".."));
    if !path.starts_with('/') || path.len() > PATH || path.chars().any(char::is_control) || odd {
        return Err(FileFailure::Unsupported(BAD_PATH));
    }
    Ok(())
}
/// Parent and name. None: the root folder.
fn split(path: &str) -> Option<(&str, &str)> {
    let (parent, name) = path.trim_end_matches('/').rsplit_once('/')?;
    Some((if parent.is_empty() { "/" } else { parent }, name))
}
/// The same absolute path without empty segments.
fn tidy(path: &str) -> String {
    let parts: Vec<_> = path.split('/').filter(|part| !part.is_empty()).collect();
    format!("/{}", parts.join("/"))
}
fn join(folder: &str, name: &str) -> String {
    format!("{}/{name}", folder.trim_end_matches('/'))
}
/// The port of `229 Entering Extended Passive Mode (|||6446|)`.
fn extended_port(text: &str) -> Option<u16> {
    let body = text.split_once('(')?.1.split_once(')')?.0;
    let separator = body.chars().next().filter(|c| !c.is_ascii_digit())?;
    body.split(separator)
        .nth(3)?
        .parse()
        .ok()
        .filter(|p| *p > 0)
}
/// The port of `227 Entering Passive Mode (h1,h2,h3,h4,p1,p2)`. Some servers leave
/// out the brackets. The address is not used.
fn passive_port(text: &str) -> Option<u16> {
    let values = text
        .split(|c: char| !c.is_ascii_digit() && c != ',')
        .find(|part| part.split(',').count() == 6)?;
    let values: Vec<u8> = values
        .split(',')
        .map(str::parse)
        .collect::<std::result::Result<_, _>>()
        .ok()?;
    let port = u16::from_be_bytes([*values.get(4)?, *values.get(5)?]);
    Some(port).filter(|p| *p > 0)
}
/// What a server says about where a folder leads.
#[derive(Debug, PartialEq)]
pub(crate) enum Place {
    /// It calls the folder by the path that was asked for.
    Same,
    /// It calls it by another one: a link leads there.
    Other,
    /// It cannot be entered, or PWD gives no usable path. It may be a link.
    Unknown,
}

/// The folder of `257 "/a ""quoted"" name" is the current directory`.
fn quoted_path(text: &str) -> Option<String> {
    let mut rest = text.split_once('"')?.1.chars().peekable();
    let mut path = String::new();
    loop {
        match rest.next()? {
            '"' if rest.peek() == Some(&'"') => {
                rest.next();
                path.push('"');
            }
            '"' => break,
            c => path.push(c),
        }
    }
    let known = path.starts_with('/') && !path.contains(char::REPLACEMENT_CHARACTER);
    known.then(|| tidy(&path))
}

struct Reply {
    code: u16,
    lines: Vec<String>,
}
impl Reply {
    fn good(&self) -> bool {
        (200..300).contains(&self.code)
    }
    /// The server does not know the command.
    fn unknown(&self) -> bool {
        (500..=504).contains(&self.code)
    }
    fn text(&self) -> String {
        self.lines.join("\n")
    }
}

trait Io: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Io for T {}
type Wire = Box<dyn Io>;

struct Control<S> {
    stream: BufReader<S>,
    /// Never repeat it back, even if the server echoes it.
    password: Zeroizing<String>,
    /// False from the first byte of a command until its final reply was read. A
    /// dropped operation leaves it false, and the session is not used again.
    in_step: bool,
}
impl<S: AsyncRead + AsyncWrite + Unpin> Control<S> {
    fn refused(&self, reply: &Reply) -> FileFailure {
        refused(reply.code, &self.without_password(reply))
    }
    fn without_password(&self, reply: &Reply) -> String {
        let text = reply.text();
        if self.password.is_empty() {
            text
        } else {
            text.replace(self.password.as_str(), "[redacted]")
        }
    }
    async fn line(&mut self) -> Result<String> {
        let mut line = Vec::new();
        let limit = LINE as u64 + 1;
        let n = within((&mut self.stream).take(limit).read_until(b'\n', &mut line)).await?;
        if n == 0 {
            return Err(lost());
        }
        if n > LINE || line.pop() != Some(b'\n') {
            return Err(FileFailure::other("Invalid FTP reply"));
        }
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        Ok(String::from_utf8_lossy(&line).into_owned())
    }
    /// Lines between the first and the last one may hold anything.
    async fn reply(&mut self) -> Result<Reply> {
        self.in_step = false;
        let invalid = || FileFailure::other("Invalid FTP reply");
        let first = self.line().await?;
        let code = first
            .get(..3)
            .filter(|code| code.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|code| code.parse::<u16>().ok())
            .filter(|code| (100..600).contains(code))
            .ok_or_else(invalid)?;
        let more = match first.as_bytes().get(3) {
            None | Some(b' ') => false,
            Some(b'-') => true,
            _ => return Err(invalid()),
        };
        let mut size = first.len();
        let mut lines = vec![first];
        if more {
            let last = format!("{code} ");
            loop {
                let line = self.line().await?;
                size += line.len();
                if lines.len() >= REPLY_LINES || size > REPLY {
                    return Err(FileFailure::other("FTP reply too large"));
                }
                let done = line.starts_with(&last);
                lines.push(line);
                if done {
                    break;
                }
            }
        }
        // A preliminary reply is followed by another, 421 by the end.
        self.in_step = code >= 200 && code != 421;
        Ok(Reply { code, lines })
    }
    async fn command(&mut self, command: &str) -> Result<Reply> {
        if command.contains(['\r', '\n', '\0']) {
            return Err(FileFailure::Unsupported(BAD_PATH));
        }
        self.in_step = false;
        let line = Zeroizing::new(format!("{command}\r\n"));
        let stream = self.stream.get_mut();
        within(async {
            stream.write_all(line.as_bytes()).await?;
            stream.flush().await
        })
        .await?;
        self.reply().await
    }
    /// A command that changes something: without its reply the result is unknown.
    async fn change(&mut self, command: &str) -> Result<Reply> {
        self.command(command).await.map_err(|error| match error {
            FileFailure::Other(_) => FileFailure::Unfinished(None),
            error => error,
        })
    }
    /// An idle server may have closed the connection or said that it will.
    async fn alive(&mut self) -> bool {
        self.in_step
            && poll_fn(|cx| {
                let quiet = Pin::new(&mut self.stream).poll_fill_buf(cx).is_pending();
                Poll::Ready(quiet)
            })
            .await
    }
}

enum Opened {
    Data(Wire),
    /// The server finished without a data connection.
    Nothing,
    Refused(Reply),
}

/// What a listing was made of.
#[derive(Default)]
struct Lines {
    entries: usize,
    /// The folder itself, its parent, totals and empty lines.
    known: usize,
    unknown: usize,
    /// The server ended the listing with an error, but the session goes on.
    refused: Option<FileFailure>,
}
impl Lines {
    /// A folder that cannot be read must not look empty.
    fn complete(self) -> Result<()> {
        match self.refused {
            Some(error) => Err(error),
            None if self.entries == 0 && self.unknown > 0 => Err(FileFailure::other(FORMAT)),
            None => Ok(()),
        }
    }
}

struct Session {
    control: Control<Wire>,
    peer: SocketAddr,
    tls: Option<tls::Session>,
    home: String,
    /// What the server offers, until it refuses it.
    epsv: bool,
    mlsd: bool,
    mlst: bool,
    list_all: bool,
    size: bool,
}
impl Session {
    async fn login(login: &Login, pins: &impl Pins, roots: Option<RootCertStore>) -> Result<Self> {
        let encrypted = match login.protocol {
            Protocol::Ftps => true,
            Protocol::Ftp => false,
            Protocol::Sftp => return Err(FileFailure::Unsupported("This host does not use FTP.")),
        };
        // Before anything is sent. `command` would refuse them as well.
        let split = |text: &str| text.contains(['\r', '\n', '\0']);
        if split(&login.username) || split(&login.password) {
            return Err(FileFailure::Unsupported(BAD_LOGIN));
        }
        let tls = if encrypted {
            let pin = pins.pin(&login.address, login.port).await?;
            Some(match roots {
                Some(roots) => tls::Session::with_roots(&login.address, pin, roots)?,
                None => tls::Session::new(&login.address, pin)?,
            })
        } else {
            None
        };
        let stream = connect((login.address.as_str(), login.port)).await?;
        let peer = stream.peer_addr().map_err(|_| lost())?;
        let mut control = Control {
            stream: BufReader::new(stream),
            password: login.password.clone(),
            in_step: false,
        };
        let mut reply = control.reply().await?;
        if reply.code == 120 {
            reply = control.reply().await?;
        }
        if reply.code != 220 {
            return Err(control.refused(&reply));
        }
        let wire: Wire = match &tls {
            None => Box::new(control.stream.into_inner()),
            Some(tls) => {
                if control.command("AUTH TLS").await?.code != 234 {
                    return Err(FileFailure::EncryptionUnavailable);
                }
                // Anything here was sent in clear, possibly by somebody else.
                if !control.stream.buffer().is_empty() {
                    return Err(FileFailure::other(
                        "The server sent data before the encryption started.",
                    ));
                }
                Box::new(tls.handshake(control.stream.into_inner()).await?)
            }
        };
        let mut control = Control {
            stream: BufReader::new(wire),
            password: control.password,
            in_step: true,
        };
        if encrypted {
            for command in ["PBSZ 0", "PROT P"] {
                if control.command(command).await?.code != 200 {
                    return Err(FileFailure::EncryptionUnavailable);
                }
            }
        }
        let mut reply = control.command(&format!("USER {}", login.username)).await?;
        if reply.code == 331 {
            let pass = Zeroizing::new(format!("PASS {}", login.password.as_str()));
            reply = control.command(&pass).await?;
        }
        if !matches!(reply.code, 230 | 232) {
            let text = control.without_password(&reply);
            return Err(if encrypted {
                refused(reply.code, &text)
            } else {
                refused_login(reply.code, &text, &login.username)
            });
        }
        let features = control.command("FEAT").await?;
        let known = features.good();
        let has = |name: &str| {
            known
                && features.lines.iter().skip(1).any(|line| {
                    let word = line.split_whitespace().next().unwrap_or_default();
                    word.eq_ignore_ascii_case(name)
                })
        };
        let (utf8, mlst) = (has("UTF8"), has("MLST"));
        // Without a feature list, only trying tells.
        let size = !known || has("SIZE");
        let mlsd = !known || mlst || has("MLSD");
        if utf8 {
            // Some servers refuse this because they always use UTF-8.
            control.command("OPTS UTF8 ON").await?;
        }
        let reply = control.command("TYPE I").await?;
        if !reply.good() {
            return Err(control.refused(&reply));
        }
        let mut session = Self {
            control,
            peer,
            tls,
            home: "/".into(),
            epsv: true,
            mlsd,
            mlst,
            list_all: true,
            size,
        };
        if let Some(home) = session.current().await? {
            session.home = home;
        }
        Ok(session)
    }

    async fn current(&mut self) -> Result<Option<String>> {
        let reply = self.control.command("PWD").await?;
        Ok(Some(reply)
            .filter(|reply| reply.code == 257)
            .and_then(|reply| quoted_path(&reply.text())))
    }
    /// Listings work on the current folder: servers read options and patterns in
    /// the argument of LIST, and answer for a missing folder as for an empty one.
    async fn enter(&mut self, folder: &str) -> Result<()> {
        let reply = self.control.command(&format!("CWD {folder}")).await?;
        if reply.good() {
            Ok(())
        } else {
            Err(self.control.refused(&reply))
        }
    }
    /// CWD and PWD. The folder above must be canonical.
    async fn place(&mut self, folder: &str) -> Result<Place> {
        match self.enter(folder).await {
            Err(error) if !self.control.in_step => return Err(error),
            Err(_) => return Ok(Place::Unknown),
            Ok(()) => {}
        }
        Ok(match self.current().await? {
            Some(at) if at == folder => Place::Same,
            Some(_) => Place::Other,
            None => Place::Unknown,
        })
    }
    /// [`Session::place`] of an item, with the folder above it made canonical.
    async fn item_place(&mut self, path: &str) -> Result<Place> {
        let Some((parent, name)) = split(path) else {
            return Ok(Place::Same);
        };
        match self.enter(parent).await {
            Err(error) if !self.control.in_step => return Err(error),
            Err(_) => return Ok(Place::Unknown),
            Ok(()) => {}
        }
        match self.current().await? {
            Some(parent) => self.place(&join(&parent, name)).await,
            None => Ok(Place::Unknown),
        }
    }
    async fn is_folder(&mut self, path: &str) -> Result<bool> {
        let reply = self.control.command(&format!("CWD {path}")).await?;
        Ok(reply.good())
    }

    async fn passive(&mut self) -> Result<TcpStream> {
        let invalid = || FileFailure::other("Invalid reply to the passive mode request");
        let mut port = None;
        if self.epsv {
            let reply = self.control.command("EPSV").await?;
            if reply.code == 229 {
                port = Some(extended_port(&reply.text()).ok_or_else(invalid)?);
            } else {
                self.epsv = false;
            }
        }
        let port = match port {
            Some(port) => port,
            None => {
                let reply = self.control.command("PASV").await?;
                if reply.code != 227 {
                    return Err(self.control.refused(&reply));
                }
                let text = reply.text();
                passive_port(text.get(4..).unwrap_or_default()).ok_or_else(invalid)?
            }
        };
        // Always the host that we are signed in to, whatever PASV says.
        let mut address = self.peer;
        address.set_port(port);
        connect(address).await
    }
    async fn open(&mut self, command: &str) -> Result<Opened> {
        let stream = self.passive().await?;
        let reply = self.control.command(command).await?;
        match reply.code {
            100..=199 => {}
            200..=299 => return Ok(Opened::Nothing),
            _ => return Ok(Opened::Refused(reply)),
        }
        let Some(tls) = &self.tls else {
            return Ok(Opened::Data(Box::new(stream)));
        };
        match tls.handshake(stream).await {
            Ok(stream) => Ok(Opened::Data(Box::new(stream))),
            // The session stays out of step: it ends here.
            Err(
                error @ (FileFailure::CertificateChanged { .. }
                | FileFailure::CertificateUntrusted(_)),
            ) => Err(error),
            Err(FileFailure::Timeout) => Err(FileFailure::Timeout),
            Err(_) => {
                let error = FileFailure::other("The encrypted data connection was refused.");
                Err(self.explain(error).await)
            }
        }
    }
    /// Explain a broken data connection: a server that gives up on a transfer
    /// closes it and says why on the control connection. Close our side first.
    async fn explain(&mut self, error: FileFailure) -> FileFailure {
        match timeout(EXPLAIN, self.control.reply()).await {
            Ok(Ok(reply)) if reply.code >= 400 => self.control.refused(&reply),
            _ => error,
        }
    }
    async fn completed(&mut self) -> Result<()> {
        let reply = self.control.reply().await?;
        if reply.good() {
            Ok(())
        } else {
            Err(self.control.refused(&reply))
        }
    }

    /// Hand over the rows of a folder. Links are not looked up.
    async fn rows(&mut self, folder: &str, each: Each<'_>) -> Result<()> {
        self.enter(folder).await?;
        self.here(each).await
    }
    /// The rows of the current folder.
    async fn here(&mut self, each: Each<'_>) -> Result<()> {
        if self.mlsd {
            match self.open("MLSD").await? {
                Opened::Data(data) => {
                    return self.lines(data, listing::facts, each).await?.complete();
                }
                Opened::Nothing => return Ok(()),
                Opened::Refused(reply) if reply.unknown() => self.mlsd = false,
                Opened::Refused(reply) => return Err(self.control.refused(&reply)),
            }
        }
        // `-a` shows hidden files. It also lists `.`, so a reply without any row
        // means that the server took it for a name. Some then refuse it, before or
        // after they opened the data connection.
        let mut refused = false;
        if self.list_all {
            match self.open("LIST -a").await? {
                Opened::Data(data) => {
                    let lines = self.lines(data, listing::list, each).await?;
                    let empty = lines.refused.is_none() && lines.unknown == 0 && lines.known > 0;
                    if lines.entries > 0 || empty {
                        return lines.complete();
                    }
                    refused = lines.refused.is_some();
                }
                Opened::Nothing => {}
                Opened::Refused(_) => refused = true,
            }
        }
        let some = match self.open("LIST").await? {
            Opened::Data(data) => {
                let lines = self.lines(data, listing::list, each).await?;
                let some = lines.entries > 0;
                lines.complete()?;
                some
            }
            Opened::Nothing => false,
            // Some servers have no other words for an empty folder.
            Opened::Refused(reply) if reply.text().to_ascii_lowercase().contains("no files") => {
                false
            }
            Opened::Refused(reply) => return Err(self.control.refused(&reply)),
        };
        // A folder that is empty or refused either way says nothing about `-a`.
        if refused || some {
            self.list_all = false;
        }
        Ok(())
    }
    /// Read a listing to its end. Lines that were not understood are handed over
    /// as soon as there is an item. Without one they are only counted.
    async fn lines(
        &mut self,
        data: Wire,
        parse: fn(&str, i64) -> Row<'_>,
        each: Each<'_>,
    ) -> Result<Lines> {
        let now = listing::now();
        let mut data = BufReader::with_capacity(BLOCK, data);
        let mut lines = Lines::default();
        let mut held: Vec<String> = Vec::new();
        let mut line = Vec::new();
        let stopped = loop {
            line.clear();
            let limit = 2 * LINE as u64;
            // Under TLS an end without its closing message is an error here: a
            // shortened listing would look complete.
            match within((&mut data).take(limit).read_until(b'\n', &mut line)).await {
                Ok(0) => break None,
                Ok(n) if n as u64 == limit => {
                    break Some(FileFailure::other("Invalid FTP listing"));
                }
                Ok(_) => {}
                Err(error) => {
                    drop(data);
                    let error = self.explain(error).await;
                    if !self.control.in_step {
                        return Err(error);
                    }
                    lines.refused = Some(error);
                    return Ok(lines);
                }
            }
            let text = String::from_utf8_lossy(&line);
            let text = text.trim_end_matches(['\r', '\n']);
            let taken = match parse(text, now) {
                Row::Entry(name, entry) => {
                    lines.entries += 1;
                    held.drain(..)
                        .try_for_each(|line| each(Raw::Line(&line), listing::unread(&line)))
                        .and_then(|()| each(Raw::Name(name), entry))
                }
                Row::Known => {
                    lines.known += 1;
                    Ok(())
                }
                Row::Unknown => {
                    lines.unknown += 1;
                    if lines.entries > 0 {
                        each(Raw::Line(text), listing::unread(text))
                    } else if held.len() < BATCH {
                        held.push(text.to_owned());
                        Ok(())
                    } else {
                        Err(FileFailure::other(FORMAT))
                    }
                }
            };
            if let Err(error) = taken {
                break Some(error);
            }
            if lines.entries + lines.known + lines.unknown > ROWS {
                break Some(FileFailure::TooManyEntries);
            }
        };
        drop(data);
        if let Some(error) = stopped {
            // Whatever the server says about our hanging up.
            let _ = timeout(EXPLAIN, self.control.reply()).await;
            return Err(error);
        }
        let reply = self.control.reply().await?;
        if !reply.good() {
            let error = self.control.refused(&reply);
            if !self.control.in_step {
                return Err(error);
            }
            lines.refused = Some(error);
        }
        Ok(lines)
    }

    /// None: the server has no such item. A listing alone never shows that,
    /// because it can leave out hidden items and hold rows that are not
    /// understood, and because the server may not tell upper from lower case.
    async fn stat(&mut self, path: &str) -> Result<Option<Entry>> {
        let Some((parent, name)) = split(path) else {
            return Ok(Some(listing::root()));
        };
        let mut exists = false;
        if self.mlst {
            let reply = self.control.command(&format!("MLST {path}")).await?;
            if reply.good() {
                let found =
                    reply.lines.iter().skip(1).find_map(|line| {
                        listing::single(line.strip_prefix(' ').unwrap_or(line), name)
                    });
                if found.is_some() {
                    return Ok(found);
                }
                exists = true;
            } else if reply.unknown() {
                self.mlst = false;
            } else {
                match self.control.refused(&reply) {
                    FileFailure::NotFound => return Ok(None),
                    error @ FileFailure::PermissionDenied => return Err(error),
                    // Unclear or in another language: look at the folder.
                    _ => {}
                }
            }
        }
        match self.enter(parent).await {
            Err(FileFailure::NotFound) => return Ok(None),
            entered => entered?,
        }
        let mut found = None;
        // A row that was not understood may be this item.
        let mut doubt = false;
        let (end, link) = (format!(" {name}"), format!(" {name} -> "));
        let mut each = |raw: Raw<'_>, entry: Entry| {
            match raw {
                Raw::Name(raw) if raw == name => found = found.take().or(Some(entry)),
                Raw::Name(_) => {}
                Raw::Line(line) => doubt |= line.ends_with(&end) || line.contains(&link),
            }
            Ok(())
        };
        let failed = match self.here(&mut each).await {
            Err(error) if !self.control.in_step => return Err(error),
            // About the listing, not about this item.
            Err(FileFailure::NotFound) => Some(FileFailure::other(UNCLEAR)),
            listed => listed.err(),
        };
        if found.is_some() {
            return Ok(found);
        }
        if exists || self.is_folder(path).await? {
            return Ok(Some(listing::unlisted(name, 0)));
        }
        if let Some(size) = self.length(path).await? {
            return Ok(Some(listing::unlisted(name, size)));
        }
        // The only question that covers items of every kind.
        let reply = self.control.command(&format!("RNFR {path}")).await?;
        if reply.code == 350 {
            // Some servers refuse whatever comes next, if it is not RNTO.
            self.control.command("NOOP").await?;
            return Ok(Some(listing::unlisted(name, 0)));
        }
        match self.control.refused(&reply) {
            FileFailure::NotFound => Ok(None),
            // Without a reason, as vsftpd words it.
            FileFailure::Other(_) if reply.code == 550 && failed.is_none() && !doubt => Ok(None),
            FileFailure::Other(_) => Err(failed.unwrap_or_else(|| FileFailure::other(UNCLEAR))),
            error => Err(error),
        }
    }

    /// The first half of a rename. RNTO is only ever sent directly after it.
    async fn offer(&mut self, from: &str) -> Result<()> {
        let reply = self.control.command(&format!("RNFR {from}")).await?;
        if reply.code == 350 {
            Ok(())
        } else {
            Err(self.control.refused(&reply))
        }
    }
    async fn relink(&mut self, from: &str, to: &str) -> Result<()> {
        self.offer(from).await?;
        self.changed(&format!("RNTO {to}")).await
    }
    async fn changed(&mut self, command: &str) -> Result<()> {
        let reply = self.control.change(command).await?;
        if reply.good() {
            Ok(())
        } else {
            Err(self.control.refused(&reply))
        }
    }
    async fn store(
        &mut self,
        path: &str,
        source: &mut (dyn AsyncRead + Send + Unpin),
        meter: &Meter,
    ) -> Result<()> {
        let mut data = match self.open(&format!("STOR {path}")).await? {
            Opened::Data(data) => data,
            Opened::Nothing => return Err(FileFailure::other("Invalid FTP reply")),
            Opened::Refused(reply) => return Err(self.control.refused(&reply)),
        };
        let mut block = vec![0; BLOCK];
        let sent = loop {
            // The source has its own rule for silence.
            let n = match source.read(&mut block).await {
                Ok(n) => n,
                Err(error) => {
                    drop(data);
                    let _ = timeout(EXPLAIN, self.control.reply()).await;
                    return Err(local(error, "The source could not be read."));
                }
            };
            let part = block.get(..n).unwrap_or_default();
            if part.is_empty() {
                break within(data.shutdown()).await;
            }
            if let Err(error) = within(data.write_all(part)).await {
                break Err(error);
            }
            meter.add(n);
        };
        if let Err(error) = sent {
            drop(data);
            return Err(self.explain(error).await);
        }
        // Closing with unread input, such as TLS session tickets, would reset the
        // connection and could cost the server the end of the file.
        let _ = timeout(DRAIN, async {
            while matches!(data.read(&mut block).await, Ok(n) if n > 0) {}
        })
        .await;
        drop(data);
        self.completed().await
    }

    async fn fetch(
        &mut self,
        path: &str,
        sink: &mut (dyn AsyncWrite + Send + Unpin),
        meter: &Meter,
    ) -> Result<u64> {
        let mut data = match self.open(&format!("RETR {path}")).await? {
            Opened::Data(data) => data,
            Opened::Nothing => return Err(FileFailure::other("Invalid FTP reply")),
            Opened::Refused(reply) => return Err(self.control.refused(&reply)),
        };
        let mut block = vec![0; BLOCK];
        let mut total = 0;
        let mut cut = false;
        loop {
            let n = match timeout(IDLE, data.read(&mut block)).await {
                Ok(Ok(n)) => n,
                // TLS without its closing message, which some servers leave out.
                Ok(Err(e)) if self.tls.is_some() && e.kind() == io::ErrorKind::UnexpectedEof => {
                    cut = true;
                    0
                }
                other => {
                    drop(data);
                    let error = other.map_or(FileFailure::Timeout, |_| lost());
                    return Err(self.explain(error).await);
                }
            };
            let part = block.get(..n).unwrap_or_default();
            if part.is_empty() {
                break;
            }
            let written = match timeout(STALL, sink.write_all(part)).await {
                Ok(written) => written
                    .map_err(|error| local(error, "The destination could not take the data.")),
                Err(_) => Err(FileFailure::Cancelled),
            };
            if let Err(error) = written {
                drop(data);
                let _ = timeout(EXPLAIN, self.control.reply()).await;
                return Err(error);
            }
            total += n as u64;
            meter.add(n);
        }
        drop(data);
        self.completed().await?;
        if cut && self.length(path).await? != Some(total) {
            return Err(FileFailure::other(
                "The encrypted transfer ended early. The file may be incomplete.",
            ));
        }
        match timeout(STALL, sink.flush()).await {
            Ok(done) => {
                done.map_err(|e| local(e, "The destination could not take the data."))?;
            }
            Err(_) => return Err(FileFailure::Cancelled),
        }
        Ok(total)
    }
    async fn length(&mut self, path: &str) -> Result<Option<u64>> {
        if !self.size {
            return Ok(None);
        }
        let reply = self.control.command(&format!("SIZE {path}")).await?;
        self.size = !reply.unknown();
        Ok(Some(reply)
            .filter(|reply| reply.code == 213)
            .and_then(|reply| reply.text().get(4..)?.trim().parse().ok()))
    }
}
fn moved(name: &str) -> FileFailure {
    FileFailure::other(&format!(
        "The file could not be replaced. The original may now be named {name} in the same folder."
    ))
}

/// The original that one operation moved aside, as in [`Ftp::displaced`].
pub(super) type Aside = Lock<Option<(String, String)>>;

struct Inner {
    session: Mutex<Session>,
    chmod: AtomicBool,
    leftover: Lock<Option<String>>,
    displaced: Lock<Option<(String, String)>>,
}
/// One signed-in control connection. Clones share it, and its operations wait for
/// each other. A transfer that should not block browsing needs its own `connect`.
#[derive(Clone)]
pub(crate) struct Ftp(Arc<Inner>);
impl std::fmt::Debug for Ftp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Ftp")
    }
}
impl Ftp {
    /// The protocol of `login` is used as it is, never another one. For plain FTP
    /// the caller has asked first, see [`Login::needs_consent`].
    pub(crate) async fn connect(login: &Login, pins: &impl Pins) -> Result<Self> {
        Self::start(login, pins, None).await
    }
    async fn start(login: &Login, pins: &impl Pins, roots: Option<RootCertStore>) -> Result<Self> {
        let session = Session::login(login, pins, roots).await?;
        Ok(Self(Arc::new(Inner {
            session: Mutex::new(session),
            chmod: AtomicBool::new(true),
            leftover: Lock::new(None),
            displaced: Lock::new(None),
        })))
    }
    async fn session(&self) -> Result<MutexGuard<'_, Session>> {
        let mut session = self.0.session.lock().await;
        if session.control.alive().await {
            Ok(session)
        } else {
            Err(lost())
        }
    }
    /// True: nothing more can be done here, connect again. Waits for a running
    /// operation. A dropped operation also ends the session.
    pub(crate) async fn closed(&self) -> bool {
        self.session().await.is_err()
    }
    /// The latest partial file, or old copy of a replaced one, that could not be
    /// removed, also after the future was dropped. Remove it with `remove_file` on
    /// a new session, but look at [`Self::displaced`] first.
    pub(crate) fn leftover(&self) -> Option<String> {
        self.leftover_lock().clone()
    }
    /// An original that was moved aside for a replacement which did not finish: its
    /// present path and the one it belongs to. Never remove it. If nothing is at
    /// the second path, rename it back on a new session. It may also still be, or
    /// be again, at the second path, when the connection ended during a rename.
    #[cfg(test)]
    pub(crate) fn displaced(&self) -> Option<(String, String)> {
        self.displaced_lock().clone()
    }
    fn displaced_lock(&self) -> std::sync::MutexGuard<'_, Option<(String, String)>> {
        self.0.displaced.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// Both for the session and for the operation that `note` belongs to.
    fn set_displaced(&self, note: &Aside, value: Option<(String, String)>) {
        note.lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone_from(&value);
        *self.displaced_lock() = value;
    }
    fn leftover_lock(&self) -> std::sync::MutexGuard<'_, Option<String>> {
        self.0.leftover.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) async fn home(&self) -> Result<String> {
        Ok(self.session().await?.home.clone())
    }
    /// Whether a folder is what its path says. The folder above it must be
    /// canonical. For every decision to enter or change a folder.
    pub(crate) async fn place(&self, folder: &str) -> Result<Place> {
        valid(folder)?;
        self.session().await?.place(folder).await
    }
    /// The server's own name for a folder. FTP cannot resolve a link to a file.
    /// Where PWD gives no usable path this is the path that was asked for, so it
    /// does not tell that there is no link: see [`Ftp::place`].
    pub(crate) async fn resolve(&self, path: &str) -> Result<String> {
        if path.len() > PATH || path.chars().any(char::is_control) {
            return Err(FileFailure::Unsupported(BAD_PATH));
        }
        let mut session = self.session().await?;
        let path = match path {
            "" | "." => session.home.clone(),
            _ if path.starts_with('/') => path.to_owned(),
            _ => join(&session.home, path),
        };
        let Err(error) = session.enter(&path).await else {
            return Ok(session.current().await?.unwrap_or_else(|| tidy(&path)));
        };
        match split(&path) {
            Some((parent, name)) if !matches!(name, "." | "..") => {
                session.enter(parent).await?;
                let parent = session.current().await?.unwrap_or_else(|| parent.into());
                Ok(join(&parent, name))
            }
            _ => Err(error),
        }
    }
    /// Links whose targets are looked up come last. Only the first `LINKS` are, the
    /// others go out with `link_folder` unset. A row that was not understood is an
    /// entry that is not usable. An error of the sink ends the listing and is
    /// returned.
    pub(crate) async fn list(&self, path: &str, sink: Sink<'_>) -> Result<()> {
        valid(path)?;
        let mut session = self.session().await?;
        let mut links = Vec::new();
        let mut batch = Vec::new();
        let mut each = |_: Raw<'_>, row: Entry| {
            let open = row.kind == EntryKind::Link && row.usable && !row.link_folder;
            if open && links.len() < LINKS {
                links.push(row);
                return Ok(());
            }
            batch.push(row);
            if batch.len() < BATCH {
                return Ok(());
            }
            sink(std::mem::take(&mut batch))
        };
        session.rows(path, &mut each).await?;
        for link in &mut links {
            link.link_folder = session.is_folder(&join(path, &link.name)).await?;
        }
        for rows in [batch, links] {
            if !rows.is_empty() {
                sink(rows)?;
            }
        }
        Ok(())
    }
    pub(crate) async fn stat(&self, path: &str, follow: bool) -> Result<Option<Entry>> {
        valid(path)?;
        let mut session = self.session().await?;
        let mut entry = session.stat(path).await?;
        if let Some(link) = entry.as_mut().filter(|e| e.kind == EntryKind::Link) {
            link.link_folder = session.is_folder(path).await?;
            if follow && link.link_folder {
                link.kind = EntryKind::Folder;
                link.link_folder = false;
                (link.size, link.mode, link.owner, link.modified) = (0, None, None, None);
            } else if follow {
                match session.length(path).await? {
                    Some(size) => {
                        link.kind = EntryKind::File;
                        (link.size, link.mode, link.owner, link.modified) =
                            (size, None, None, None);
                    }
                    None if session.size => return Ok(None),
                    // The server cannot tell. It stays a link.
                    None => {}
                }
            }
        }
        Ok(entry)
    }
    pub(crate) async fn mkdir(&self, path: &str) -> Result<()> {
        valid(path)?;
        let mut session = self.session().await?;
        let Err(error) = session.changed(&format!("MKD {path}")).await else {
            return Ok(());
        };
        // The reply seldom says that something is there already.
        if session.control.in_step && matches!(session.stat(path).await, Ok(Some(_))) {
            return Err(FileFailure::Exists);
        }
        Err(error)
    }
    /// The target is checked first, but FTP cannot rule out that one appears
    /// between the check and the rename. Only files are ever replaced.
    pub(crate) async fn rename(&self, from: &str, to: &str, replace: bool) -> Result<()> {
        self.rename_noting(from, to, replace, &Aside::default())
            .await
    }
    pub(super) async fn rename_noting(
        &self,
        from: &str,
        to: &str,
        replace: bool,
        note: &Aside,
    ) -> Result<()> {
        valid(from)?;
        valid(to)?;
        if from == to {
            return Ok(());
        }
        let mut session = self.session().await?;
        match session.stat(to).await? {
            None => session.relink(from, to).await,
            Some(target) if replace && target.kind == EntryKind::File => {
                match session.stat(from).await? {
                    None => Err(FileFailure::NotFound),
                    Some(source) if source.kind == EntryKind::File => {
                        self.replace(&mut session, from, to, note).await
                    }
                    Some(source) if unseen(&source) => Err(FileFailure::Unsupported(UNSEEN)),
                    Some(_) => Err(FileFailure::Exists),
                }
            }
            Some(target) if replace && unseen(&target) => Err(FileFailure::Unsupported(UNSEEN)),
            Some(_) => Err(FileFailure::Exists),
        }
    }
    /// A link is removed, not its target.
    pub(crate) async fn remove_file(&self, path: &str) -> Result<()> {
        valid(path)?;
        self.session().await?.changed(&format!("DELE {path}")).await
    }
    pub(crate) async fn remove_folder(&self, path: &str) -> Result<()> {
        valid(path)?;
        let mut session = self.session().await?;
        let result = session.changed(&format!("RMD {path}")).await;
        if matches!(result, Err(FileFailure::Other(_))) && session.control.in_step {
            let mut empty = true;
            let mut each = |_: Raw<'_>, _: Entry| {
                empty = false;
                Ok(())
            };
            if session.rows(path, &mut each).await.is_ok() && !empty {
                return Err(FileFailure::NotEmpty);
            }
        }
        result
    }
    /// Refused on a link, because the server would follow it. Without MLST the
    /// check lists the folder.
    pub(crate) async fn chmod(&self, path: &str, mode: u32) -> Result<()> {
        valid(path)?;
        if !self.can().chmod {
            return Err(FileFailure::Unsupported(NO_CHMOD));
        }
        let mut session = self.session().await?;
        match session.stat(path).await? {
            None => return Err(FileFailure::NotFound),
            Some(entry) if entry.kind == EntryKind::Link => {
                return Err(FileFailure::Unsupported(NO_CHMOD_LINK));
            }
            Some(entry) if !entry.usable => return Err(FileFailure::Unsupported(UNLISTED)),
            // It may be a link that the server lists as a folder.
            Some(entry) if entry.kind == EntryKind::Folder => {
                match session.item_place(path).await? {
                    Place::Same => {}
                    Place::Other => return Err(FileFailure::Unsupported(NO_CHMOD_LINK)),
                    Place::Unknown => return Err(FileFailure::Unsupported(UNPLACED)),
                }
            }
            Some(_) => {}
        }
        self.permit(&mut session, path, mode).await
    }
    /// For a walk that has just listed the folder and knows this is no link.
    pub(crate) async fn chmod_listed(&self, path: &str, mode: u32) -> Result<()> {
        valid(path)?;
        let mut session = self.session().await?;
        self.permit(&mut session, path, mode).await
    }
    /// For a folder of a walk, looked at again. The check and the change are made
    /// under one hold of the session, so that no other command comes between
    /// them. Only [`Place::Same`] is changed.
    pub(crate) async fn chmod_folder(&self, path: &str, mode: u32) -> Result<Place> {
        valid(path)?;
        let mut session = self.session().await?;
        let place = session.place(path).await?;
        if place == Place::Same {
            self.permit(&mut session, path, mode).await?;
        }
        Ok(place)
    }
    async fn permit(&self, session: &mut Session, path: &str, mode: u32) -> Result<()> {
        if !self.can().chmod {
            return Err(FileFailure::Unsupported(NO_CHMOD));
        }
        let command = format!("SITE CHMOD {:03o} {path}", mode & 0o7777);
        let reply = session.control.change(&command).await?;
        if reply.good() {
            return Ok(());
        }
        if reply.code >= 500 {
            self.0.chmod.store(false, Ordering::Relaxed);
        }
        Err(match session.control.refused(&reply) {
            FileFailure::Other(_) if reply.code >= 500 => FileFailure::Unsupported(NO_CHMOD),
            error => error,
        })
    }
    pub(crate) async fn read(
        &self,
        path: &str,
        sink: &mut (dyn AsyncWrite + Send + Unpin),
        meter: &Meter,
    ) -> Result<u64> {
        valid(path)?;
        self.session().await?.fetch(path, sink, meter).await
    }
    /// The destination never holds a partial file. An I/O error of the source that
    /// wraps a `FileFailure`, such as `Cancelled`, is returned as that failure.
    #[cfg(test)]
    pub(crate) async fn write(
        &self,
        path: &str,
        source: &mut (dyn AsyncRead + Send + Unpin),
        how: Publish,
        meter: &Meter,
    ) -> Result<()> {
        self.publish(path, source, how, meter, &Aside::default())
            .await
    }
    async fn publish(
        &self,
        path: &str,
        source: &mut (dyn AsyncRead + Send + Unpin),
        how: Publish,
        meter: &Meter,
        note: &Aside,
    ) -> Result<()> {
        valid(path)?;
        let (folder, _) = split(path).ok_or(FileFailure::Exists)?;
        let mut session = self.session().await?;
        let target = session.stat(path).await?;
        let mode = match (how, &target) {
            (Publish::New { mode }, None) => mode,
            (Publish::Replace, None) => None,
            (Publish::Replace, Some(old)) if old.kind == EntryKind::File => old.mode,
            (Publish::Replace, Some(old)) if old.kind == EntryKind::Link => {
                return Err(FileFailure::Unsupported(LINK_TARGET));
            }
            (Publish::Replace, Some(old)) if unseen(old) => {
                return Err(FileFailure::Unsupported(UNSEEN));
            }
            _ => return Err(FileFailure::Exists),
        };
        // The one pattern that [`is_partial`] accepts.
        let name = format!(".rs-termix-{}.part", uuid::Uuid::new_v4().simple());
        let part = join(folder, &name);
        *self.leftover_lock() = Some(part.clone());
        let mut pending = Pending {
            meter,
            path: Some(part.clone()),
            refused: false,
        };
        let done = async {
            session.store(&part, source, meter).await?;
            if let Some(mode) = mode {
                self.keep_mode(&mut session, &part, mode, target.is_some())
                    .await?;
            }
            // Look again: a long upload leaves time for another file to appear.
            match session.stat(path).await? {
                None => {
                    session.relink(&part, path).await?;
                    *self.leftover_lock() = None;
                    Ok(())
                }
                Some(now) if target.is_some() && now.kind == EntryKind::File => {
                    self.replace(&mut session, &part, path, note).await
                }
                Some(_) => Err(FileFailure::Exists),
            }
        }
        .await;
        if done.is_ok() {
            pending.path = None;
        } else if discard(&mut session, &part).await {
            pending.path = None;
            *self.leftover_lock() = None;
        } else {
            // It stayed although the session still works.
            pending.refused = session.control.in_step;
        }
        done
    }
    /// Rename over a file. Servers that refuse that get the old file moved aside,
    /// so that it exists under one of the two names at every moment.
    async fn replace(
        &self,
        session: &mut Session,
        from: &str,
        to: &str,
        note: &Aside,
    ) -> Result<()> {
        // A source that cannot be renamed is no reason to touch the target.
        session.offer(from).await?;
        let Err(error) = session.changed(&format!("RNTO {to}")).await else {
            *self.leftover_lock() = None;
            return Ok(());
        };
        let Some((folder, _)) = split(to).filter(|_| session.control.in_step) else {
            return Err(error);
        };
        // Short, or the redaction of errors would take it for a key.
        let id = uuid::Uuid::new_v4().simple().to_string();
        let name = format!(".rs-termix-{}.bak", id.get(..16).unwrap_or(&id));
        let aside = join(folder, &name);
        // Before the move: this future can be dropped at any time.
        self.set_displaced(note, Some((aside.clone(), to.to_owned())));
        match session.relink(to, &aside).await {
            Ok(()) => {}
            Err(_) if session.control.in_step => {
                self.set_displaced(note, None);
                return Err(error);
            }
            Err(_) => return Err(moved(&name)),
        }
        if let Err(error) = session.relink(from, to).await {
            if session.control.in_step && session.relink(&aside, to).await.is_ok() {
                self.set_displaced(note, None);
                return Err(error);
            }
            return Err(moved(&name));
        }
        // The replacement is done: what is left aside is an old copy.
        *self.leftover_lock() = Some(aside.clone());
        self.set_displaced(note, None);
        if session.changed(&format!("DELE {aside}")).await.is_ok() {
            *self.leftover_lock() = None;
        }
        Ok(())
    }
    /// Without SITE CHMOD a new file gets the server's default. A replacement must
    /// not become readable for more people than the original.
    async fn keep_mode(
        &self,
        session: &mut Session,
        part: &str,
        mode: u32,
        replacing: bool,
    ) -> Result<()> {
        let Err(error) = self.permit(session, part, mode).await else {
            return Ok(());
        };
        if !session.control.in_step {
            return Err(error);
        }
        let wider = |now: u32| now & 0o777 & !mode != 0;
        if replacing
            && session
                .stat(part)
                .await?
                .and_then(|entry| entry.mode)
                .is_some_and(wider)
        {
            return Err(FileFailure::Unsupported(MODE_LOST));
        }
        Ok(())
    }
    pub(crate) fn can(&self) -> Abilities {
        Abilities {
            chmod: self.0.chmod.load(Ordering::Relaxed),
            links: true,
            exclusive_create: false,
            space: false,
        }
    }
}
/// Puts the partial file of one write on its meter, unless it is gone, also
/// when the write is dropped. A `.bak` file holds an original and is never
/// reported here: see [`Remote::leftover`].
struct Pending<'a> {
    meter: &'a Meter,
    path: Option<String>,
    /// The server answered and kept the file.
    refused: bool,
}
impl Drop for Pending<'_> {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            self.meter.set_leftover(Some(Leftover {
                path,
                refused: self.refused,
                complete: false,
            }));
        }
    }
}
/// An item that exists and that the listing does not show: it has no known kind.
fn unseen(entry: &Entry) -> bool {
    entry.kind == EntryKind::Other && !entry.usable
}
/// True: the partial file is gone.
async fn discard(session: &mut Session, part: &str) -> bool {
    if !session.control.in_step {
        return false;
    }
    let removal = async {
        session.changed(&format!("DELE {part}")).await.is_ok()
            || (session.control.in_step && matches!(session.stat(part).await, Ok(None)))
    };
    timeout(CLEANUP, removal).await.unwrap_or(false)
}

/// Ends an upload once the meter is cancelled, also while the source has
/// nothing to give.
struct Cancellable<'a> {
    source: &'a mut (dyn AsyncRead + Send + Unpin),
    meter: &'a Meter,
    cancelled: Pin<Box<dyn Future<Output = ()> + Send + 'a>>,
}
impl AsyncRead for Cancellable<'_> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if self.meter.is_cancelled() || self.cancelled.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Err(io::Error::other(FileFailure::Cancelled)));
        }
        Pin::new(&mut *self.source).poll_read(cx, buf)
    }
}

impl Remote for Ftp {
    fn closed(&self) -> Pin<Box<dyn Future<Output = bool> + Send + '_>> {
        Box::pin(Ftp::closed(self))
    }
    fn can(&self) -> Abilities {
        Ftp::can(self)
    }
    fn home(&self) -> Call<'_, String> {
        Box::pin(Ftp::home(self))
    }
    fn resolve<'a>(&'a self, path: &'a str) -> Call<'a, String> {
        Box::pin(Ftp::resolve(self, path))
    }
    fn place<'a>(&'a self, folder: &'a str) -> Call<'a, Place> {
        Box::pin(Ftp::place(self, folder))
    }
    fn readlink<'a>(&'a self, _path: &'a str) -> Call<'a, Option<String>> {
        Box::pin(std::future::ready(Ok(None)))
    }
    fn list<'a>(&'a self, path: &'a str, sink: Rows<'a>) -> Call<'a, ()> {
        Box::pin(Ftp::list(self, path, sink))
    }
    fn stat<'a>(&'a self, path: &'a str, follow: bool) -> Call<'a, Option<Entry>> {
        Box::pin(Ftp::stat(self, path, follow))
    }
    fn space<'a>(&'a self, _path: &'a str) -> Call<'a, Option<u64>> {
        Box::pin(std::future::ready(Ok(None)))
    }
    fn mkdir<'a>(&'a self, path: &'a str) -> Call<'a, ()> {
        Box::pin(Ftp::mkdir(self, path))
    }
    fn rename<'a>(&'a self, from: &'a str, to: &'a str, replace: bool) -> Call<'a, ()> {
        Box::pin(Ftp::rename(self, from, to, replace))
    }
    fn remove_file<'a>(&'a self, path: &'a str) -> Call<'a, ()> {
        Box::pin(Ftp::remove_file(self, path))
    }
    fn remove_folder<'a>(&'a self, path: &'a str) -> Call<'a, ()> {
        Box::pin(Ftp::remove_folder(self, path))
    }
    fn chmod<'a>(&'a self, path: &'a str, mode: u32) -> Call<'a, ()> {
        Box::pin(Ftp::chmod(self, path, mode))
    }
    fn chmod_folder<'a>(&'a self, path: &'a str, mode: u32) -> Call<'a, Place> {
        Box::pin(Ftp::chmod_folder(self, path, mode))
    }
    fn remove_partial<'a>(&'a self, path: &'a str) -> Call<'a, ()> {
        Box::pin(async move {
            if !super::sftp::is_partial(path) {
                return Err(FileFailure::Unsupported(
                    "Only an unfinished upload can be removed here.",
                ));
            }
            match Ftp::remove_file(self, path).await {
                Ok(()) => Ok(()),
                // It had been renamed or was never created. Servers seldom say so.
                Err(failure) => match Ftp::stat(self, path, false).await {
                    Ok(None) => Ok(()),
                    _ => Err(failure),
                },
            }
        })
    }
    fn leftover(&self) -> Option<String> {
        Ftp::leftover(self)
    }
    fn read<'a>(
        &'a self,
        path: &'a str,
        sink: &'a mut (dyn AsyncWrite + Send + Unpin),
        meter: &'a Meter,
    ) -> Call<'a, u64> {
        Box::pin(async move {
            // Reading changes nothing, so it can simply be dropped. That ends
            // the session.
            tokio::select! {
                biased;
                () = meter.cancelled() => Err(FileFailure::Cancelled),
                read = Ftp::read(self, path, sink, meter) => read,
            }
        })
    }
    /// A cancel is noticed between blocks and while the source is silent; a
    /// server that takes nothing ends it after `IDLE`.
    fn write<'a>(
        &'a self,
        path: &'a str,
        source: &'a mut (dyn AsyncRead + Send + Unpin),
        how: Publish,
        meter: &'a Meter,
    ) -> Call<'a, ()> {
        Box::pin(async move {
            self.write_noting(path, source, how, meter, &Aside::default())
                .await
        })
    }
}
impl Ftp {
    /// [`Remote::write`], with the original that it moves aside put on `note`.
    pub(super) async fn write_noting(
        &self,
        path: &str,
        source: &mut (dyn AsyncRead + Send + Unpin),
        how: Publish,
        meter: &Meter,
        note: &Aside,
    ) -> Result<()> {
        if meter.is_cancelled() {
            return Err(FileFailure::Cancelled);
        }
        let mut source = Cancellable {
            source,
            meter,
            cancelled: Box::pin(meter.cancelled()),
        };
        self.publish(path, &mut source, how, meter, note).await
    }
}

#[cfg(test)]
pub(super) mod tests;
