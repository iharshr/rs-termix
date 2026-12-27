//! An SFTP v3 server in memory, with faults. Requests take effect in the order
//! they arrive. Replies wait in a queue, so that a test can delay and shuffle
//! them.
use super::*;
use crate::files::lock;
use std::sync::Mutex;
use tokio::{io::DuplexStream, sync::Notify, task::JoinHandle};

/// What the server does instead of its work.
#[derive(Clone, Copy, Debug)]
pub(super) enum Answer {
    Status(u32),
    /// Do the work, but reply only after the client has given up.
    Late,
    WrongId,
    WrongKind,
    /// End the session without a reply.
    Hangup,
}
#[derive(Clone, Debug)]
pub(super) enum Node {
    File(Vec<u8>),
    Folder,
    Link(String),
    /// Opening it blocks the session for good.
    Fifo,
}
#[derive(Clone, Debug)]
pub(super) struct Item {
    pub(super) node: Node,
    pub(super) mode: u32,
    pub(super) owner: (u32, u32),
    /// Reported by STAT and FSTAT instead of the length.
    pub(super) size: Option<u64>,
}
/// What READDIR has not returned yet. None: a file.
type Rows = Option<VecDeque<Vec<u8>>>;
pub(super) struct World {
    /// By raw path.
    pub(super) items: std::collections::BTreeMap<Vec<u8>, Item>,
    handles: HashMap<Vec<u8>, (Vec<u8>, Rows)>,
    opened: u32,
    /// One entry for each request, such as `open /d/file 18`.
    pub(super) log: Vec<String>,
    pub(super) special: Vec<(&'static str, Answer)>,
    /// Before each reply.
    pub(super) delay: Duration,
    /// State of the generator, if replies come in any order.
    pub(super) shuffle: Option<u64>,
    /// State of the generator, if READ returns less than asked.
    pub(super) short: Option<u64>,
    /// Bytes until every WRITE is refused as if the disk were full.
    pub(super) room: Option<usize>,
    pub(super) extensions: Vec<(&'static str, &'static str)>,
    /// Names in one READDIR reply.
    pub(super) page: usize,
    /// Read-only files can be written, as by root.
    pub(super) privileged: bool,
    outstanding: usize,
    outstanding_max: usize,
    fifo_opened: bool,
}
fn draw(state: &mut u64) -> usize {
    *state = state
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    (*state >> 33) as usize
}
#[derive(Clone)]
pub(super) struct Server(Arc<Mutex<World>>);
/// One session. Dropping it leaves the session to the client.
pub(super) struct Session {
    pub(super) closed: watch::Sender<Option<SshError>>,
    task: JoinHandle<()>,
}
impl Session {
    /// Cut the connection.
    pub(super) fn cut(&self, reason: Option<SshError>) {
        self.closed.send_replace(reason);
        self.task.abort();
    }
    /// Once the client is gone and everything it sent has been handled.
    pub(super) async fn finished(self) {
        let _ = self.task.await;
    }
}
impl Server {
    pub(super) fn new() -> Self {
        let server = Self(Arc::new(Mutex::new(World {
            items: Default::default(),
            handles: HashMap::new(),
            opened: 0,
            log: vec![],
            special: vec![],
            delay: Duration::ZERO,
            shuffle: None,
            short: None,
            room: None,
            extensions: vec![
                ("posix-rename@openssh.com", "1"),
                ("fsync@openssh.com", "1"),
                ("statvfs@openssh.com", "2"),
            ],
            page: 100,
            privileged: false,
            outstanding: 0,
            outstanding_max: 0,
            fifo_opened: false,
        })));
        server.add("/", Node::Folder);
        server.add("/d", Node::Folder);
        server
    }
    pub(super) fn with<T>(&self, change: impl FnOnce(&mut World) -> T) -> T {
        change(&mut lock(&self.0))
    }
    /// Existing items belong to user 1000, new ones to root.
    pub(super) fn add(&self, path: impl AsRef<[u8]>, node: Node) {
        let mode = match node {
            Node::File(_) => 0o100644,
            Node::Folder => 0o040755,
            Node::Link(_) => 0o120777,
            Node::Fifo => 0o010644,
        };
        let item = Item {
            node,
            mode,
            owner: (1000, 1000),
            size: None,
        };
        self.with(|w| w.items.insert(path.as_ref().to_vec(), item));
    }
    pub(super) fn file(&self, path: &str, data: &[u8]) {
        self.add(path, Node::File(data.to_vec()));
    }
    pub(super) fn special(&self, special: Vec<(&'static str, Answer)>) {
        self.with(|w| w.special = special);
    }
    pub(super) fn data(&self, path: &str) -> Option<Vec<u8>> {
        self.with(|w| match w.items.get(path.as_bytes()).map(|i| &i.node) {
            Some(Node::File(data)) => Some(data.clone()),
            _ => None,
        })
    }
    pub(super) fn mode(&self, path: &str) -> u32 {
        self.with(|w| w.items[path.as_bytes()].mode & 0o7777)
    }
    pub(super) fn log(&self) -> Vec<String> {
        self.with(|w| w.log.clone())
    }
    pub(super) fn requests(&self) -> usize {
        self.with(|w| w.log.len())
    }
    pub(super) fn count(&self, entry: &str) -> usize {
        self.with(|w| w.log.iter().filter(|e| *e == entry).count())
    }
    /// Requests that had no reply at the same time, at most.
    pub(super) fn outstanding_max(&self) -> usize {
        self.with(|w| w.outstanding_max)
    }
    pub(super) fn partials(&self) -> usize {
        self.with(|w| w.items.keys().filter(|k| k.ends_with(b".part")).count())
    }
    pub(super) fn open_handles(&self) -> usize {
        self.with(|w| w.handles.len())
    }
    pub(super) fn fifo_opened(&self) -> bool {
        self.with(|w| w.fifo_opened)
    }
    /// The client's ends of a new session.
    pub(super) fn streams(&self, pipe: usize) -> (DuplexStream, Session) {
        let (client, server) = tokio::io::duplex(pipe);
        let closed = watch::Sender::new(None);
        let task = tokio::spawn(serve(self.0.clone(), server));
        (client, Session { closed, task })
    }
    pub(super) async fn connect_over(&self, pipe: usize) -> (Sftp, Session) {
        let (client, session) = self.streams(pipe);
        let (output, input) = tokio::io::split(client);
        let sftp = Sftp::open_session(input, output, session.closed.subscribe()).await;
        (sftp.unwrap(), session)
    }
    pub(super) async fn connect(&self) -> (Sftp, Session) {
        self.connect_over(64 * 1024).await
    }
}

async fn serve(world: Arc<Mutex<World>>, stream: DuplexStream) {
    let (mut input, mut output) = tokio::io::split(stream);
    let queue: Mutex<Vec<(Vec<u8>, bool)>> = Mutex::default();
    let filled = Notify::new();
    let reading = async {
        while let Ok(n) = input.read_u32().await {
            let mut packet = vec![0; n as usize];
            // A frame is never cut off.
            input.read_exact(&mut packet).await.unwrap();
            let Some((reply, late)) = lock(&world).handle(&packet) else {
                if lock(&world).fifo_opened {
                    std::future::pending::<()>().await;
                }
                return;
            };
            lock(&queue).push((reply, late));
            filled.notify_one();
        }
        // Everything has been handled. Nobody waits for the replies.
    };
    let replying = async {
        loop {
            let waiting = !lock(&queue).is_empty();
            if !waiting {
                filled.notified().await;
                continue;
            }
            let delay = lock(&world).delay;
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            let (reply, late) = {
                let mut queue = lock(&queue);
                let mut world = lock(&world);
                let index = match &mut world.shuffle {
                    Some(state) => draw(state) % queue.len(),
                    None => 0,
                };
                queue.remove(index)
            };
            if late {
                tokio::time::sleep(crate::files::IDLE * 2).await;
            }
            let mut frame = vec![];
            string(&mut frame, &reply);
            {
                // Before the client can react to it.
                let mut world = lock(&world);
                world.outstanding = world.outstanding.saturating_sub(1);
            }
            // The client may have gone while requests are still queued.
            let _ = output.write_all(&frame).await;
        }
    };
    tokio::select! {
        () = reading => {}
        () = replying => {}
    }
}

fn attributes(item: &Item) -> Vec<u8> {
    let length = match &item.node {
        Node::File(data) => data.len() as u64,
        _ => 0,
    };
    let mut b = vec![];
    number(&mut b, 1 | 2 | 4 | 8);
    b.extend(item.size.unwrap_or(length).to_be_bytes());
    for value in [item.owner.0, item.owner.1, item.mode, 7, 1_700_000_000] {
        number(&mut b, value);
    }
    b
}
fn code(code: u32) -> (u8, Vec<u8>) {
    let mut b = vec![];
    number(&mut b, code);
    string(&mut b, if code == 0 { b"" } else { b"refused" });
    string(&mut b, b"");
    (STATUS, b)
}
fn parent(path: &[u8]) -> Vec<u8> {
    match path.iter().rposition(|b| *b == b'/') {
        Some(0) | None => b"/".to_vec(),
        Some(at) => path[..at].to_vec(),
    }
}
impl World {
    fn follow(&self, path: &[u8]) -> Vec<u8> {
        let mut path = path.to_vec();
        while path.len() > 1 && path.ends_with(b"/") {
            path.pop();
        }
        for _ in 0..8 {
            match self.items.get(&path).map(|item| &item.node) {
                Some(Node::Link(target)) => path = target.clone().into_bytes(),
                _ => break,
            }
        }
        path
    }
    /// The reply and whether it is late. None: the session blocks or ends.
    fn handle(&mut self, packet: &[u8]) -> Option<(Vec<u8>, bool)> {
        if packet[0] == 1 {
            let mut reply = vec![2, 0, 0, 0, 3];
            for (name, data) in &self.extensions {
                string(&mut reply, name.as_bytes());
                string(&mut reply, data.as_bytes());
            }
            return Some((reply, false));
        }
        self.outstanding += 1;
        self.outstanding_max = self.outstanding_max.max(self.outstanding);
        let mut c = Cursor(&packet[5..]);
        let subject = c.string().unwrap().to_vec();
        let shown = String::from_utf8_lossy(&subject).into_owned();
        let shown = if shown.ends_with(".part") {
            "part".to_owned()
        } else {
            shown
        };
        let mut peek = Cursor(c.0);
        let entry = match packet[0] {
            OPEN => format!("open {shown} {}", peek.number().unwrap()),
            CLOSE => "close".into(),
            READ_AT => "read".into(),
            WRITE_AT => "write".into(),
            LSTAT => "lstat".into(),
            FSTAT => "fstat".into(),
            SETSTAT => format!("setstat path {}", peek.number().unwrap()),
            FSETSTAT => format!("setstat {}", peek.number().unwrap()),
            OPENDIR => "opendir".into(),
            READDIR => "readdir".into(),
            REMOVE => format!("remove {shown}"),
            MKDIR => "mkdir".into(),
            RMDIR => "rmdir".into(),
            REALPATH => "realpath".into(),
            STAT => "stat".into(),
            RENAME => "rename".into(),
            READLINK => "readlink".into(),
            EXTENDED => shown.split('@').next().unwrap().to_owned(),
            kind => panic!("unexpected request {kind}"),
        };
        let answer = self.special.iter().find(|(name, _)| *name == entry);
        let answer = answer.map(|(_, answer)| *answer);
        self.log.push(entry);
        let mut id = packet[1..5].to_vec();
        let (kind, body) = match answer {
            Some(Answer::Hangup) => return None,
            Some(Answer::Status(status)) => {
                // It is closed all the same, as in OpenSSH.
                if packet[0] == CLOSE {
                    self.handles.remove(&subject);
                }
                code(status)
            }
            Some(Answer::WrongKind) => (EXTENDED_REPLY, vec![0; 4]),
            answer => {
                if matches!(answer, Some(Answer::WrongId)) {
                    id = vec![255; 4];
                }
                match self.work(packet[0], &subject, c) {
                    Some(Ok(reply)) => reply,
                    Some(Err(status)) => code(status),
                    None => {
                        self.fifo_opened = true;
                        return None;
                    }
                }
            }
        };
        let mut reply = vec![kind];
        reply.extend(id);
        reply.extend(body);
        Some((reply, matches!(answer, Some(Answer::Late))))
    }
    fn new_handle(&mut self, path: Vec<u8>, rows: Rows) -> (u8, Vec<u8>) {
        // The lowest free number, as in OpenSSH: a second CLOSE hits another file.
        let handle = (0_u32..)
            .map(|n| n.to_be_bytes().to_vec())
            .find(|h| !self.handles.contains_key(h))
            .unwrap();
        self.opened += 1;
        self.handles.insert(handle.clone(), (path, rows));
        (HANDLE, blob(&handle))
    }
    fn work(
        &mut self,
        kind: u8,
        subject: &[u8],
        mut c: Cursor,
    ) -> Option<Result<(u8, Vec<u8>), u32>> {
        const DONE: Result<(u8, Vec<u8>), u32> = Err(0);
        Some(match kind {
            OPEN => {
                let flags = c.number().unwrap();
                let path = self.follow(subject);
                let mode = c.attrs().unwrap().mode.unwrap_or(0o644);
                let nowhere = !self.items.contains_key(&parent(&path));
                let privileged = self.privileged;
                match self.items.get_mut(&path) {
                    Some(_) if flags & EXCLUSIVE != 0 => Err(4),
                    Some(item) => match &mut item.node {
                        Node::Fifo => return None,
                        Node::Folder | Node::Link(_) => Err(4),
                        Node::File(_)
                            if flags & WRITE != 0 && item.mode & 0o222 == 0 && !privileged =>
                        {
                            Err(3)
                        }
                        Node::File(data) => {
                            if flags & TRUNCATE != 0 {
                                data.clear();
                            }
                            Ok(self.new_handle(path, None))
                        }
                    },
                    None if flags & CREATE == 0 || nowhere => Err(2),
                    None => {
                        let item = Item {
                            node: Node::File(vec![]),
                            mode: 0o100000 | mode,
                            owner: (0, 0),
                            size: None,
                        };
                        self.items.insert(path.clone(), item);
                        Ok(self.new_handle(path, None))
                    }
                }
            }
            CLOSE => self.handles.remove(subject).map_or(Err(4), |_| DONE),
            READ_AT => {
                let offset = c.long().unwrap() as usize;
                let mut length = c.number().unwrap() as usize;
                let Some((path, _)) = self.handles.get(subject) else {
                    return Some(Err(4));
                };
                let Node::File(data) = &self.items[path].node else {
                    return Some(Err(4));
                };
                let rest = data.get(offset..).unwrap_or_default();
                if rest.is_empty() {
                    return Some(Err(1));
                }
                if let Some(state) = &mut self.short {
                    length = 1 + draw(state) % length;
                }
                Ok((DATA, blob(&rest[..length.min(rest.len())])))
            }
            WRITE_AT => {
                let offset = c.long().unwrap() as usize;
                let new = c.string().unwrap();
                if let Some(room) = &mut self.room {
                    match room.checked_sub(new.len()) {
                        Some(left) => *room = left,
                        None => return Some(Err(4)),
                    }
                }
                let Some((path, _)) = self.handles.get(subject) else {
                    return Some(Err(4));
                };
                // The name may have been removed.
                if let Some(Item {
                    node: Node::File(data),
                    ..
                }) = self.items.get_mut(path)
                {
                    let end = offset + new.len();
                    data.resize(data.len().max(end), 0);
                    data[offset..end].copy_from_slice(new);
                }
                DONE
            }
            // With a slash at the end it follows, as in OpenSSH.
            LSTAT if !subject.ends_with(b"/") => match self.items.get(subject) {
                Some(item) => Ok((ATTRS, attributes(item))),
                None => Err(2),
            },
            LSTAT | STAT => match self.items.get(&self.follow(subject)) {
                Some(item) => Ok((ATTRS, attributes(item))),
                None => Err(2),
            },
            FSTAT => match self.handles.get(subject) {
                Some((path, _)) => Ok((ATTRS, attributes(&self.items[path]))),
                None => Err(4),
            },
            SETSTAT | FSETSTAT => {
                let path = match kind {
                    SETSTAT => self.follow(subject),
                    _ => self.handles[subject].0.clone(),
                };
                let Some(item) = self.items.get_mut(&path) else {
                    return Some(Err(2));
                };
                // `attrs` reads these two in the order of the protocol.
                let attrs = c.attrs().unwrap();
                if let Some(owner) = attrs.owner {
                    item.owner = owner;
                }
                if let Some(mode) = attrs.mode {
                    item.mode = item.mode & 0o170000 | mode;
                }
                DONE
            }
            OPENDIR => {
                let path = self.follow(subject);
                if !matches!(self.items.get(&path), Some(item) if matches!(item.node, Node::Folder))
                {
                    return Some(Err(2));
                }
                let mut rows = VecDeque::new();
                for name in [&b"."[..], b".."] {
                    let mut row = blob(name);
                    string(&mut row, b"long");
                    row.extend(attributes(&self.items[&path]));
                    rows.push_back(row);
                }
                for (key, item) in &self.items {
                    if parent(key) == path && key != b"/" {
                        let start = if path == b"/" { 1 } else { path.len() + 1 };
                        let mut row = blob(&key[start..]);
                        string(&mut row, b"long");
                        row.extend(attributes(item));
                        rows.push_back(row);
                    }
                }
                Ok(self.new_handle(path, Some(rows)))
            }
            READDIR => {
                let page = self.page;
                let Some((_, Some(rows))) = self.handles.get_mut(subject) else {
                    return Some(Err(4));
                };
                let rows: Vec<_> = rows.drain(..page.min(rows.len())).collect();
                if rows.is_empty() {
                    return Some(Err(1));
                }
                let mut b = vec![];
                number(&mut b, rows.len() as u32);
                b.extend(rows.concat());
                Ok((NAME, b))
            }
            REMOVE => match self.items.get(subject).map(|item| &item.node) {
                None => Err(2),
                Some(Node::Folder) => Err(4),
                Some(_) => {
                    self.items.remove(subject);
                    DONE
                }
            },
            MKDIR => {
                if self.items.contains_key(subject) {
                    return Some(Err(4));
                }
                if !self.items.contains_key(&parent(subject)) {
                    return Some(Err(2));
                }
                self.add_folder(subject);
                DONE
            }
            RMDIR => {
                let folder =
                    matches!(self.items.get(subject), Some(i) if matches!(i.node, Node::Folder));
                if !folder
                    || self
                        .items
                        .keys()
                        .any(|k| k != subject && parent(k) == subject)
                {
                    return Some(Err(4));
                }
                self.items.remove(subject);
                DONE
            }
            REALPATH => {
                let path = match subject {
                    b"." => b"/d".to_vec(),
                    path => self.follow(path),
                };
                let mut b = vec![];
                number(&mut b, 1);
                string(&mut b, &path);
                string(&mut b, &path);
                number(&mut b, 0);
                Ok((NAME, b))
            }
            READLINK => match self.items.get(subject).map(|item| &item.node) {
                Some(Node::Link(target)) => {
                    let mut b = vec![];
                    number(&mut b, 1);
                    string(&mut b, target.as_bytes());
                    string(&mut b, b"");
                    number(&mut b, 0);
                    Ok((NAME, b))
                }
                _ => Err(4),
            },
            RENAME => {
                let to = c.string().unwrap().to_vec();
                if self.items.contains_key(&to) {
                    return Some(Err(4));
                }
                self.rename(subject, to)
            }
            EXTENDED if subject.starts_with(b"posix-rename") => {
                let from = c.string().unwrap().to_vec();
                let to = c.string().unwrap().to_vec();
                self.rename(&from, to)
            }
            EXTENDED if subject.starts_with(b"fsync") => DONE,
            EXTENDED if subject.starts_with(b"statvfs") => {
                let mut b = vec![];
                for value in [8192_u64, 4096, 100, 50, 10, 0, 0, 0, 0, 0, 255] {
                    b.extend(value.to_be_bytes());
                }
                Ok((EXTENDED_REPLY, b))
            }
            _ => Err(8),
        })
        .map(|result| match result {
            Err(0) => Ok(code(0)),
            result => result,
        })
    }
    fn add_folder(&mut self, path: &[u8]) {
        let item = Item {
            node: Node::Folder,
            mode: 0o040755,
            owner: (0, 0),
            size: None,
        };
        self.items.insert(path.to_vec(), item);
    }
    fn rename(&mut self, from: &[u8], to: Vec<u8>) -> Result<(u8, Vec<u8>), u32> {
        if !self.items.contains_key(&parent(&to)) {
            return Err(2);
        }
        let item = self.items.remove(from).ok_or(2_u32)?;
        self.items.insert(to, item);
        Err(0)
    }
}
