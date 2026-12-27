//! The client against an FTP and FTPS server in this process. Certificates, names
//! and passwords are made up here.

use super::*;
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair};
use std::collections::BTreeMap;
use tokio::net::TcpListener;
use tokio_rustls::{
    TlsAcceptor,
    rustls::{HandshakeKind, ServerConfig, pki_types::PrivatePkcs8KeyDer},
};

pub(in crate::files) const PASSWORD: &str = "synthetic-Pa55";

#[derive(Clone, Debug, PartialEq)]
pub(in crate::files) enum Node {
    Folder,
    File(Vec<u8>),
    Link(&'static str),
}

pub(in crate::files) struct Lab {
    pub(in crate::files) greeting: &'static str,
    pub(in crate::files) features: &'static [&'static str],
    /// Replies that take the place of the ordinary one, by command prefix.
    pub(in crate::files) refuse: Vec<(&'static str, &'static str)>,
    /// Replies to PWD, by the folder the session is in.
    pub(in crate::files) pwd: Vec<(&'static str, &'static str)>,
    /// Text of every LIST, instead of the folder's content.
    pub(in crate::files) listing: Option<&'static str>,
    /// MLSD and MLST call every link a folder.
    pub(in crate::files) links_as_folders: bool,
    /// The reply after the data of `LIST -a`, which then has no rows.
    pub(in crate::files) late: Option<&'static str>,
    /// The next rename to a name that is free, except of temporary files, is never
    /// answered.
    pub(in crate::files) hangs: AtomicBool,
    /// The control connection ends once, at the next command with this verb.
    pub(in crate::files) hang_up: Lock<Option<&'static str>>,
    /// `LIST -a` finds nothing, as if `-a` were a name.
    pub(in crate::files) no_options: bool,
    /// A rename over an existing file is refused.
    pub(in crate::files) keeps_target: bool,
    /// Partial files cannot be renamed at all.
    pub(in crate::files) keeps_part: bool,
    pub(in crate::files) tls: Option<TlsAcceptor>,
    /// Another certificate for data connections.
    pub(in crate::files) data_tls: Option<TlsAcceptor>,
    /// Sent in clear directly behind the reply to AUTH.
    pub(in crate::files) inject: &'static str,
    /// End data connections without the closing message of TLS.
    pub(in crate::files) cut: bool,
    /// Data connections close after this many bytes of an upload, with 552.
    pub(in crate::files) quota: Option<usize>,
    /// What the server received, line by line.
    pub(in crate::files) log: Lock<Vec<String>>,
    pub(in crate::files) nodes: Lock<BTreeMap<String, Node>>,
    pub(in crate::files) modes: Lock<BTreeMap<String, u32>>,
    pub(in crate::files) handshakes: Lock<Vec<HandshakeKind>>,
}
impl Default for Lab {
    fn default() -> Self {
        let nodes = [
            ("/", Node::Folder),
            ("/home", Node::Folder),
            ("/home/docs", Node::Folder),
            ("/home/docs/inner", Node::File(b"x".to_vec())),
            ("/home/empty", Node::Folder),
            ("/home/a file", Node::File(b"hello".to_vec())),
            ("/home/current", Node::Link("/home/docs")),
            ("/home/alias", Node::Link("/home/a file")),
        ];
        Self {
            greeting: "220 ready\r\n",
            features: &["MLST type*;size*;modify*;", "UTF8", "SIZE"],
            refuse: vec![],
            pwd: vec![],
            listing: None,
            links_as_folders: false,
            late: None,
            hangs: AtomicBool::new(false),
            hang_up: Lock::default(),
            no_options: false,
            keeps_target: false,
            keeps_part: false,
            tls: None,
            data_tls: None,
            inject: "",
            cut: false,
            quota: None,
            log: Lock::default(),
            nodes: Lock::new(nodes.map(|(path, node)| (path.into(), node)).into()),
            modes: Lock::default(),
            handshakes: Lock::default(),
        }
    }
}
pub(in crate::files) struct Running {
    pub(in crate::files) lab: Arc<Lab>,
    pub(in crate::files) port: u16,
}
impl Lab {
    /// A server without MLSD and MLST.
    pub(in crate::files) fn old() -> Self {
        Self {
            features: &["SIZE"],
            ..Self::default()
        }
    }
    fn refusing(refuse: &[(&'static str, &'static str)]) -> Self {
        Self {
            refuse: refuse.to_vec(),
            ..Self::default()
        }
    }
    pub(in crate::files) async fn start(self) -> Running {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let lab = Arc::new(self);
        let served = lab.clone();
        tokio::spawn(async move {
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                let lab = served.clone();
                tokio::spawn(async move { lab.serve(stream).await });
            }
        });
        Running { lab, port }
    }
    fn path(folder: &str, name: &str) -> String {
        let path = if name.starts_with('/') {
            name.to_owned()
        } else {
            join(folder, name)
        };
        if path == "/" {
            path
        } else {
            path.trim_end_matches('/').into()
        }
    }
    fn node(&self, path: &str) -> Option<Node> {
        self.nodes.lock().unwrap().get(path).cloned()
    }
    /// Where the path leads, through every link on the way.
    fn target(&self, path: &str) -> String {
        let mut at = String::new();
        for name in path.split('/').filter(|name| !name.is_empty()) {
            at = format!("{at}/{name}");
            if let Some(Node::Link(target)) = self.node(&at) {
                at = target.into();
            }
        }
        if at.is_empty() { "/".into() } else { at }
    }
    fn mode(&self, path: &str) -> u32 {
        *self.modes.lock().unwrap().get(path).unwrap_or(&0o644)
    }
    fn facts(&self, path: &str, name: &str) -> String {
        let (kind, size) = match self.node(path) {
            Some(Node::Folder) => ("dir", 0),
            Some(Node::File(data)) => ("file", data.len()),
            Some(Node::Link(_)) if self.links_as_folders => ("dir", 0),
            _ => ("OS.unix=symlink", 0),
        };
        let mode = self.mode(path);
        format!("type={kind};size={size};UNIX.mode={mode:04o}; {name}\r\n")
    }
    fn long(&self, path: &str, name: &str) -> String {
        let (kind, size, arrow) = match self.node(path) {
            Some(Node::File(data)) => ('-', data.len(), String::new()),
            Some(Node::Link(target)) => ('l', 1, format!(" -> {target}")),
            _ => ('d', 0, String::new()),
        };
        let mode = self.mode(path);
        let bits: String = (0..9)
            .map(|i| {
                if mode & (0o400 >> i) == 0 {
                    '-'
                } else {
                    ['r', 'w', 'x'][i % 3]
                }
            })
            .collect();
        format!("{kind}{bits} 1 7 8 {size} Jan 12 2026 {name}{arrow}\r\n")
    }
    fn children(&self, folder: &str) -> Vec<(String, String)> {
        let nodes = self.nodes.lock().unwrap();
        nodes
            .keys()
            .filter_map(|path| {
                let (parent, name) = split(path)?;
                (parent == folder && !name.is_empty()).then(|| (path.clone(), name.into()))
            })
            .collect()
    }
    /// Never buffers, so nothing is lost when TLS starts.
    async fn line(stream: &mut Wire) -> Option<String> {
        let mut line = vec![];
        loop {
            match stream.read_u8().await.ok()? {
                b'\n' => break,
                byte => line.push(byte),
            }
        }
        Some(String::from_utf8_lossy(&line).trim_end().into())
    }
    async fn serve(self: Arc<Self>, stream: TcpStream) -> Option<()> {
        let mut wire: Wire = Box::new(stream);
        wire.write_all(self.greeting.as_bytes()).await.ok()?;
        let (mut folder, mut from) = ("/home".to_string(), String::new());
        let mut passive = None;
        let mut private = false;
        loop {
            let line = Self::line(&mut wire).await?;
            self.log.lock().unwrap().push(line.clone());
            let refusal = self
                .refuse
                .iter()
                .find(|(prefix, _)| line.starts_with(prefix));
            if let Some((_, reply)) = refusal {
                wire.write_all(format!("{reply}\r\n").as_bytes())
                    .await
                    .ok()?;
                continue;
            }
            let (verb, rest) = line.split_once(' ').unwrap_or((&line, ""));
            if self
                .hang_up
                .lock()
                .unwrap()
                .take_if(|v| *v == verb)
                .is_some()
            {
                return None;
            }
            let path = Self::path(&folder, rest);
            let node = self.node(&path);
            let mut reply = match verb {
                "AUTH" if self.tls.is_some() => {
                    let text = format!("234 Go\r\n{}", self.inject);
                    wire.write_all(text.as_bytes()).await.ok()?;
                    let acceptor = self.tls.clone()?;
                    wire = Box::new(acceptor.accept(wire).await.ok()?);
                    continue;
                }
                "AUTH" => "502 Unknown command".into(),
                "PROT" => {
                    private = true;
                    "200 Private".into()
                }
                "PBSZ" | "TYPE" | "OPTS" => "200 OK".into(),
                "USER" => "331 Password".into(),
                "PASS" if rest == PASSWORD => "230 Welcome".into(),
                "PASS" => format!("530 Login {rest} incorrect"),
                "FEAT" => {
                    let lines: String = self.features.iter().map(|f| format!(" {f}\r\n")).collect();
                    format!("211-Features\r\n{lines}211 End")
                }
                "PWD" => match self.pwd.iter().find(|(at, _)| *at == folder) {
                    Some((_, reply)) => (*reply).into(),
                    None => format!("257 \"{}\" is current", folder.replace('"', "\"\"")),
                },
                "CWD" => match self.node(&self.target(&path)) {
                    Some(Node::Folder) => {
                        folder = self.target(&path);
                        "250 OK".into()
                    }
                    _ => "550 No such file or directory".into(),
                },
                "EPSV" | "PASV" => {
                    let listener = TcpListener::bind("127.0.0.1:0").await.ok()?;
                    let port = listener.local_addr().ok()?.port();
                    passive = Some(listener);
                    if verb == "EPSV" {
                        format!("229 Extended (|||{port}|)")
                    } else {
                        // Not our address: the client must not go there.
                        format!("227 Passive (192,0,2,99,{},{})", port / 256, port % 256)
                    }
                }
                "MLST" => match &node {
                    Some(_) => format!("250-Listing\r\n {}250 End", self.facts(&path, &path)),
                    None => "550 No such file or directory".into(),
                },
                "SIZE" => match self.node(&self.target(&path)) {
                    Some(Node::File(data)) => format!("213 {}", data.len()),
                    _ => "550 Not a file".into(),
                },
                "MLSD" | "LIST" | "RETR" | "STOR" => {
                    let content = match (verb, &node) {
                        ("MLSD", _) if self.listing.is_some() => self.listing?.into(),
                        ("MLSD", _) => {
                            let rows = self.children(&folder);
                            let rows = rows.iter().map(|(path, name)| self.facts(path, name));
                            let rows: String = rows.collect();
                            format!("type=cdir; {folder}\r\ntype=pdir; ..\r\n{rows}").into_bytes()
                        }
                        ("LIST", _) if rest == "-a" && (self.no_options || self.late.is_some()) => {
                            vec![]
                        }
                        ("LIST", _) => match self.listing {
                            Some(text) => text.into(),
                            None => {
                                let rows = self.children(&folder);
                                let hidden = |name: &str| name.starts_with('.') && rest != "-a";
                                let rows = rows.iter().filter(|(_, name)| !hidden(name));
                                let rows: String =
                                    rows.map(|(path, name)| self.long(path, name)).collect();
                                let dots = if rest == "-a" {
                                    self.long("/", ".")
                                } else {
                                    "".into()
                                };
                                format!("total 1\r\n{dots}{rows}").into_bytes()
                            }
                        },
                        ("RETR", Some(Node::File(data))) => data.clone(),
                        ("STOR", _) => vec![],
                        _ => {
                            wire.write_all(b"550 No such file or directory\r\n")
                                .await
                                .ok()?;
                            continue;
                        }
                    };
                    wire.write_all(b"150 Ready\r\n").await.ok()?;
                    let (stream, _) = passive.take()?.accept().await.ok()?;
                    let mut data: Wire = Box::new(stream);
                    if private {
                        let acceptor = self.data_tls.clone().or(self.tls.clone())?;
                        match acceptor.accept(data).await {
                            Ok(stream) => {
                                let kind = stream.get_ref().1.handshake_kind()?;
                                self.handshakes.lock().unwrap().push(kind);
                                data = Box::new(stream);
                            }
                            Err(_) => {
                                wire.write_all(b"522 TLS failed\r\n").await.ok()?;
                                continue;
                            }
                        }
                    }
                    let done = self.transfer(verb, &path, content, data).await;
                    match self.late {
                        Some(reply) if line == "LIST -a" => reply.into(),
                        _ => done,
                    }
                }
                "RNFR" if node.is_some() => {
                    from = path.clone();
                    "350 Go on".into()
                }
                "RNTO"
                    if node.is_none()
                        && !rest.contains(".rs-termix-")
                        && self.hangs.swap(false, Ordering::Relaxed) =>
                {
                    std::future::pending().await
                }
                // As rename(2): a folder never replaces a file.
                "RNTO"
                    if self.node(&from) == Some(Node::Folder)
                        && matches!(node, Some(Node::File(_))) =>
                {
                    "550 Not a directory".into()
                }
                "RNTO" if self.keeps_target && matches!(node, Some(Node::File(_))) => {
                    "550 Rename failed".into()
                }
                "RNTO" if self.keeps_part && from.ends_with(".part") => "550 Rename failed".into(),
                "RNTO" => {
                    let mut nodes = self.nodes.lock().unwrap();
                    let moved = nodes.remove(&from)?;
                    nodes.insert(path.clone(), moved);
                    let mut modes = self.modes.lock().unwrap();
                    let mode = modes.remove(&from).unwrap_or(0o644);
                    modes.insert(path.clone(), mode);
                    "250 Renamed".into()
                }
                "MKD" if node.is_none() => {
                    self.nodes
                        .lock()
                        .unwrap()
                        .insert(path.clone(), Node::Folder);
                    format!("257 \"{path}\" created")
                }
                "DELE" if matches!(node, Some(Node::File(_) | Node::Link(_))) => {
                    self.nodes.lock().unwrap().remove(&path);
                    "250 Gone".into()
                }
                "RMD" if node == Some(Node::Folder) && self.children(&path).is_empty() => {
                    self.nodes.lock().unwrap().remove(&path);
                    "250 Gone".into()
                }
                "RNFR" | "DELE" if node.is_none() => "550 No such file or directory".into(),
                "MKD" | "DELE" | "RMD" | "RNFR" => "550 Failed".into(),
                "SITE" => {
                    let mut words = rest.splitn(3, ' ').skip(1);
                    let mode = u32::from_str_radix(words.next()?, 8).ok()?;
                    let path = words.next()?.to_owned();
                    self.modes.lock().unwrap().insert(path, mode);
                    "200 Changed".into()
                }
                _ => "502 Unknown command".to_string(),
            };
            reply.push_str("\r\n");
            wire.write_all(reply.as_bytes()).await.ok()?;
        }
    }
    async fn transfer(&self, verb: &str, path: &str, content: Vec<u8>, mut data: Wire) -> String {
        if verb == "STOR" {
            let mut received = vec![];
            if let Some(quota) = self.quota {
                received.resize(quota, 0);
                let _ = data.read_exact(&mut received).await;
                self.store(path, received);
                return "552 Quota exceeded".into();
            }
            // As strict as vsftpd: an upload needs the closing message.
            let complete = data.read_to_end(&mut received).await.is_ok();
            self.store(path, received);
            if !complete {
                return "426 Broken".into();
            }
        } else if data.write_all(&content).await.is_err() {
            return "426 Broken".into();
        }
        if self.cut {
            let _ = data.flush().await;
        } else {
            let _ = data.shutdown().await;
        }
        "226 Done".into()
    }
    fn store(&self, path: &str, data: Vec<u8>) {
        self.nodes
            .lock()
            .unwrap()
            .insert(path.into(), Node::File(data));
    }
}

/// Pins as the store will keep them.
#[derive(Default)]
struct Store(Lock<BTreeMap<(String, u16), String>>);
impl Pins for Store {
    async fn pin(&self, address: &str, port: u16) -> Result<Option<String>> {
        Ok(self.0.lock().unwrap().get(&(address.into(), port)).cloned())
    }
}
impl Running {
    fn login(&self, protocol: Protocol) -> Login {
        Login {
            address: "localhost".into(),
            port: self.port,
            username: "deploy".into(),
            password: PASSWORD.to_owned().into(),
            protocol,
        }
    }
    async fn plain(&self) -> Ftp {
        self.sign_in().await.unwrap()
    }
    async fn sign_in(&self) -> Result<Ftp> {
        Ftp::connect(&self.login(Protocol::Ftp), &Store::default()).await
    }
    async fn secure(&self, store: &Store, ca: &Ca) -> Result<Ftp> {
        Ftp::start(&self.login(Protocol::Ftps), store, Some(ca.roots())).await
    }
    fn trust(&self, store: &Store, sha256: &str) {
        let key = ("localhost".into(), self.port);
        store.0.lock().unwrap().insert(key, sha256.into());
    }
    fn log(&self) -> Vec<String> {
        self.lab.log.lock().unwrap().clone()
    }
    fn received(&self, prefix: &str) -> usize {
        self.log().iter().filter(|l| l.starts_with(prefix)).count()
    }
    /// Nothing about the account may arrive before the certificate is accepted.
    fn assert_no_account(&self) {
        for word in ["USER", "PASS", "deploy", PASSWORD] {
            assert!(!self.log().iter().any(|l| l.contains(word)), "{word}");
        }
    }
    fn names(&self) -> Vec<String> {
        self.lab.nodes.lock().unwrap().keys().cloned().collect()
    }
    fn assert_no_part(&self) {
        assert!(!self.names().iter().any(|n| n.contains(".rs-termix-")));
    }
}

pub(in crate::files) struct Ca(CertifiedIssuer<'static, KeyPair>);
pub(in crate::files) struct Leaf {
    pub(in crate::files) acceptor: TlsAcceptor,
    pub(in crate::files) sha256: String,
}
fn acceptor(cert: &rcgen::Certificate, key: &KeyPair) -> Leaf {
    use sha2::{Digest, Sha256};
    let config = ServerConfig::builder_with_provider(Arc::new(tls::provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![cert.der().clone()],
            PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
        )
        .unwrap();
    let digest = Sha256::digest(cert.der());
    Leaf {
        acceptor: TlsAcceptor::from(Arc::new(config)),
        sha256: digest.iter().map(|b| format!("{b:02x}")).collect(),
    }
}
impl Ca {
    pub(in crate::files) fn new() -> Self {
        let mut params = CertificateParams::new(vec![]).unwrap();
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let key = KeyPair::generate().unwrap();
        Self(CertifiedIssuer::self_signed(params, key).unwrap())
    }
    fn roots(&self) -> RootCertStore {
        let mut roots = RootCertStore::empty();
        roots.add(self.0.der().clone()).unwrap();
        roots
    }
    pub(in crate::files) fn issue(&self, name: &str) -> Leaf {
        self.leaf(CertificateParams::new(vec![name.into()]).unwrap())
    }
    fn leaf(&self, params: CertificateParams) -> Leaf {
        let key = KeyPair::generate().unwrap();
        acceptor(&params.signed_by(&key, &self.0).unwrap(), &key)
    }
}
pub(in crate::files) fn encrypted(leaf: &Leaf) -> Lab {
    Lab {
        tls: Some(leaf.acceptor.clone()),
        ..Lab::default()
    }
}
fn untrusted(leaf: &Leaf, reason: Reason) -> FileFailure {
    FileFailure::CertificateUntrusted(Certificate {
        sha256: leaf.sha256.clone(),
        reason,
    })
}
async fn listed(ftp: &Ftp, path: &str) -> Result<Vec<Entry>> {
    let mut all = vec![];
    let mut sink = |rows: Vec<Entry>| {
        all.extend(rows);
        Ok(())
    };
    ftp.list(path, &mut sink).await?;
    Ok(all)
}
async fn download(ftp: &Ftp, path: &str) -> Result<Vec<u8>> {
    let (mut data, meter) = (vec![], Meter::default());
    let n = ftp.read(path, &mut data, &meter).await?;
    assert_eq!((n, meter.bytes()), (data.len() as u64, data.len() as u64));
    Ok(data)
}
async fn upload(ftp: &Ftp, path: &str, mut data: &[u8], how: Publish) -> Result<()> {
    let (meter, size) = (Meter::default(), data.len() as u64);
    ftp.write(path, &mut data, how, &meter).await?;
    assert_eq!(meter.bytes(), size);
    Ok(())
}
const NEW: Publish = Publish::New { mode: Some(0o640) };

#[tokio::test]
async fn a_valid_certificate_is_accepted_and_data_connections_resume() {
    let ca = Ca::new();
    let server = encrypted(&ca.issue("localhost")).start().await;
    let ftp = server.secure(&Store::default(), &ca).await.unwrap();
    assert_eq!(listed(&ftp, "/home").await.unwrap().len(), 5);
    let data: Vec<u8> = (0..300_000u32).map(|n| n as u8).collect();
    upload(&ftp, "/home/big", &data, NEW).await.unwrap();
    assert_eq!(download(&ftp, "/home/big").await.unwrap(), data);
    let log = server.log();
    assert_eq!(log[..4], ["AUTH TLS", "PBSZ 0", "PROT P", "USER deploy"]);
    let handshakes = server.lab.handshakes.lock().unwrap().clone();
    assert_eq!(handshakes, [HandshakeKind::Resumed; 3]);
    server.assert_no_part();
}
#[tokio::test]
async fn certificates_that_need_a_decision_are_reported_before_the_login() {
    let ca = Ca::new();
    let mut old = CertificateParams::new(vec!["localhost".into()]).unwrap();
    old.not_before = rcgen::date_time_ymd(2001, 1, 1);
    old.not_after = rcgen::date_time_ymd(2002, 1, 1);
    let own = |ca: bool| {
        let mut params = CertificateParams::new(vec!["localhost".into()]).unwrap();
        if ca {
            params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        }
        let key = KeyPair::generate().unwrap();
        acceptor(&params.self_signed(&key).unwrap(), &key)
    };
    for (leaf, reason) in [
        (ca.issue("other.test"), Reason::WrongName),
        (Ca::new().issue("localhost"), Reason::UnknownIssuer),
        (own(false), Reason::UnknownIssuer),
        // As `openssl req -x509` makes them.
        (own(true), Reason::UnknownIssuer),
        (ca.leaf(old), Reason::Expired),
    ] {
        let server = encrypted(&leaf).start().await;
        let store = Store::default();
        let error = server.secure(&store, &ca).await.unwrap_err();
        assert_eq!(error, untrusted(&leaf, reason));
        server.assert_no_account();
        // The pin accepts exactly this certificate, whatever was wrong with it.
        server.trust(&store, &leaf.sha256);
        let ftp = server.secure(&store, &ca).await.unwrap();
        assert_eq!(download(&ftp, "/home/a file").await.unwrap(), b"hello");
    }
}
#[tokio::test]
async fn the_bundled_roots_do_not_know_a_private_authority() {
    let ca = Ca::new();
    let leaf = ca.issue("localhost");
    let server = encrypted(&leaf).start().await;
    let error = Ftp::connect(&server.login(Protocol::Ftps), &Store::default())
        .await
        .unwrap_err();
    assert_eq!(error, untrusted(&leaf, Reason::UnknownIssuer));
}
#[tokio::test]
async fn a_changed_pin_is_refused_until_it_is_forgotten() {
    let ca = Ca::new();
    let leaf = Ca::new().issue("localhost");
    let server = encrypted(&leaf).start().await;
    let store = Store::default();
    let stored = "ab".repeat(32);
    server.trust(&store, &stored);
    let error = server.secure(&store, &ca).await.unwrap_err();
    let offered = leaf.sha256.clone();
    assert_eq!(error, FileFailure::CertificateChanged { offered, stored });
    server.assert_no_account();

    store.0.lock().unwrap().clear();
    let error = server.secure(&store, &ca).await.unwrap_err();
    assert_eq!(error, untrusted(&leaf, Reason::UnknownIssuer));
    server.assert_no_account();

    server.trust(&store, &leaf.sha256);
    let ftp = server.secure(&store, &ca).await.unwrap();
    // A new session has no cached handshake that could outlive a forgotten pin.
    store.0.lock().unwrap().clear();
    let error = server.secure(&store, &ca).await.unwrap_err();
    assert_eq!(error, untrusted(&leaf, Reason::UnknownIssuer));
    assert!(!ftp.closed().await);
}
#[tokio::test]
async fn a_server_without_encryption_never_sees_the_account() {
    let ca = Ca::new();
    let leaf = ca.issue("localhost");
    for (verb, reply) in [
        ("AUTH", "502 Unknown command"),
        ("AUTH", "534 Not now"),
        ("PBSZ", "503 No"),
        ("PROT", "536 Not supported"),
        ("PROT", "431 Unavailable"),
    ] {
        let mut lab = encrypted(&leaf);
        lab.refuse = vec![(verb, reply)];
        let server = lab.start().await;
        let error = server.secure(&Store::default(), &ca).await.unwrap_err();
        assert_eq!(error, FileFailure::EncryptionUnavailable, "{reply}");
        server.assert_no_account();
        assert_eq!(server.received("AUTH"), 1, "one connection, no second try");
    }
}
#[tokio::test]
async fn plaintext_behind_the_auth_reply_is_an_error() {
    let ca = Ca::new();
    let mut lab = encrypted(&ca.issue("localhost"));
    lab.inject = "230 Already in\r\n";
    let server = lab.start().await;
    let error = server.secure(&Store::default(), &ca).await.unwrap_err();
    assert!(
        error.to_string().contains("before the encryption"),
        "{error}"
    );
    server.assert_no_account();
}
#[tokio::test]
async fn a_data_connection_must_present_the_same_certificate() {
    let ca = Ca::new();
    let (leaf, other) = (ca.issue("localhost"), ca.issue("localhost"));
    let mut lab = encrypted(&leaf);
    lab.data_tls = Some(other.acceptor.clone());
    let server = lab.start().await;
    let ftp = server.secure(&Store::default(), &ca).await.unwrap();
    // Valid for this name, but not the one we signed in to.
    assert_eq!(
        download(&ftp, "/home/a file").await.unwrap_err(),
        FileFailure::CertificateChanged {
            offered: other.sha256,
            stored: leaf.sha256
        }
    );
    assert!(ftp.closed().await);
}
#[tokio::test]
async fn a_tls_transfer_without_its_end_is_checked_against_the_size() {
    let ca = Ca::new();
    for (sized, complete) in [(true, true), (false, false)] {
        let mut lab = encrypted(&ca.issue("localhost"));
        lab.cut = true;
        if !sized {
            lab.features = &["MLST"];
        }
        let server = lab.start().await;
        let ftp = server.secure(&Store::default(), &ca).await.unwrap();
        assert_eq!(download(&ftp, "/home/a file").await.is_ok(), complete);
        // Nothing tells how long a listing should be.
        assert!(listed(&ftp, "/home").await.is_err());
        assert!(!ftp.closed().await);
    }
}

async fn operations(lab: Lab) {
    let server = lab.start().await;
    let ftp = server.plain().await;
    assert_eq!(ftp.home().await.unwrap(), "/home");
    for (path, resolved) in [
        ("", "/home"),
        ("docs", "/home/docs"),
        ("current", "/home/docs"),
        ("/home/current/inner", "/home/docs/inner"),
    ] {
        assert_eq!(ftp.resolve(path).await.unwrap(), resolved);
    }
    let rows = listed(&ftp, "/home").await.unwrap();
    let kinds: Vec<_> = rows
        .iter()
        .map(|row| (row.name.as_str(), row.kind, row.size, row.link_folder))
        .collect();
    use EntryKind::*;
    assert_eq!(
        kinds,
        [
            ("a file", File, 5, false),
            ("docs", Folder, 0, false),
            ("empty", Folder, 0, false),
            ("alias", Link, rows[3].size, false),
            ("current", Link, rows[4].size, true),
        ]
    );
    assert!(listed(&ftp, "/home/empty").await.unwrap().is_empty());
    assert_eq!(listed(&ftp, "/nope").await, Err(FileFailure::NotFound));

    assert_eq!(ftp.stat("/nope", false).await, Ok(None));
    assert_eq!(ftp.stat("/nope/x", false).await, Ok(None));
    assert_eq!(ftp.stat("/", false).await.unwrap().unwrap().kind, Folder);
    for (path, follow, kind, size) in [
        ("/home/current", false, Link, None),
        ("/home/current", true, Folder, Some(0)),
        ("/home/alias", true, File, Some(5)),
        ("/home/a file", false, File, Some(5)),
    ] {
        let entry = ftp.stat(path, follow).await.unwrap().unwrap();
        assert_eq!(entry.kind, kind, "{path}");
        assert!(size.is_none_or(|size| size == entry.size));
    }

    ftp.mkdir("/home/new").await.unwrap();
    assert_eq!(ftp.mkdir("/home/new").await, Err(FileFailure::Exists));
    let failed = ftp.rename("/home/a file", "/home/new", true).await;
    assert_eq!(failed, Err(FileFailure::Exists));
    ftp.rename("/home/a file", "/home/new/b", false)
        .await
        .unwrap();
    upload(&ftp, "/home/c", b"other", NEW).await.unwrap();
    assert_eq!(server.lab.mode("/home/c"), 0o640);
    let failed = ftp.rename("/home/c", "/home/new/b", false).await;
    assert_eq!(failed, Err(FileFailure::Exists));
    assert_eq!(download(&ftp, "/home/new/b").await.unwrap(), b"hello");
    ftp.rename("/home/c", "/home/new/b", true).await.unwrap();
    assert_eq!(download(&ftp, "/home/new/b").await.unwrap(), b"other");

    let failed = ftp.remove_folder("/home/new").await;
    assert_eq!(failed, Err(FileFailure::NotEmpty));
    ftp.remove_file("/home/new/b").await.unwrap();
    ftp.remove_folder("/home/new").await.unwrap();
    // The link goes, its target stays.
    ftp.remove_file("/home/current").await.unwrap();
    assert!(server.names().contains(&"/home/docs".into()));
    assert_eq!(
        ftp.remove_file("/home/current").await,
        Err(FileFailure::NotFound)
    );

    ftp.chmod("/home/docs/inner", 0o600).await.unwrap();
    assert_eq!(server.lab.mode("/home/docs/inner"), 0o600);
    assert!(matches!(
        ftp.chmod("/home/alias", 0o600).await,
        Err(FileFailure::Unsupported(_))
    ));
    assert!(ftp.can().chmod);
}
#[tokio::test]
async fn operations_work_with_facts() {
    operations(Lab::default()).await;
}
#[tokio::test]
async fn operations_work_with_list_only() {
    operations(Lab::old()).await;
    operations(Lab {
        refuse: vec![("FEAT", "500 Unknown"), ("MLSD", "500 Unknown")],
        ..Lab::default()
    })
    .await;
}
#[tokio::test]
async fn hidden_files_are_listed_when_the_server_can() {
    for (no_options, seen) in [(false, true), (true, false)] {
        let server = Lab {
            no_options,
            ..Lab::old()
        }
        .start()
        .await;
        server.lab.store("/home/.profile", vec![]);
        let ftp = server.plain().await;
        for _ in 0..2 {
            let rows = listed(&ftp, "/home").await.unwrap();
            assert_eq!(rows.iter().any(|row| row.name == ".profile"), seen);
            assert!(rows.iter().any(|row| row.name == "docs"));
        }
        assert_eq!(server.received("LIST -a"), if seen { 2 } else { 1 });
    }
}
#[tokio::test]
async fn dos_and_unknown_listings() {
    let mut lab = Lab::old();
    lab.listing =
        Some("01-12-26  10:33AM       <DIR>          My Files\r\n01-12-26  10:33AM   12 b.txt\r\n");
    let ftp = lab.start().await.plain().await;
    let rows = listed(&ftp, "/home").await.unwrap();
    assert_eq!(
        (rows[0].name.as_str(), rows[0].kind),
        ("My Files", EntryKind::Folder)
    );
    assert_eq!((rows[1].name.as_str(), rows[1].size), ("b.txt", 12));

    let mut lab = Lab::old();
    lab.listing = Some("something else\r\n");
    let ftp = lab.start().await.plain().await;
    assert!(matches!(
        listed(&ftp, "/home").await,
        Err(FileFailure::Other(_))
    ));
    assert!(!ftp.closed().await);
}
const GERMAN: &str = "total 1\r\n-rw-r--r-- 1 7 8 5 Dez 12 2026 a file\r\n";
#[tokio::test]
async fn a_folder_that_cannot_be_read_does_not_look_empty() {
    let dots = "total 1\r\ndrwxr-xr-x 1 7 8 5 Jan 12 2026 .\r\nsomething else\r\n";
    let many: &'static str = "something else\r\n".repeat(BATCH + 1).leak();
    for listing in [GERMAN, dots, many] {
        let mut lab = Lab::old();
        lab.listing = Some(listing);
        let ftp = lab.start().await.plain().await;
        let failed = listed(&ftp, "/home").await;
        assert_eq!(failed, Err(FileFailure::other(FORMAT)));
        assert!(!ftp.closed().await);
    }
}
#[tokio::test]
async fn rows_that_were_not_understood_are_shown() {
    let mut lab = Lab::old();
    lab.listing =
        Some("total 1\r\nfirst odd\r\n-rw-r--r-- 1 7 8 5 Jan 12 2026 a file\r\nd/odd\r\n");
    let ftp = lab.start().await.plain().await;
    let rows = listed(&ftp, "/home").await.unwrap();
    let rows: Vec<_> = rows.iter().map(|r| (r.name.as_str(), r.usable)).collect();
    let expected = [
        ("first odd", false),
        ("a file", true),
        ("d\u{fffd}odd", false),
    ];
    assert_eq!(rows, expected);
}
#[tokio::test]
async fn a_late_refusal_of_the_option_falls_back_to_plain_list() {
    for reply in [
        "550 -a: No such file or directory",
        "450 No such file or directory",
    ] {
        let mut lab = Lab::old();
        lab.late = Some(reply);
        let server = lab.start().await;
        let ftp = server.plain().await;
        for _ in 0..2 {
            assert_eq!(listed(&ftp, "/home").await.unwrap().len(), 5);
        }
        assert_eq!(server.received("LIST -a"), 1);
        let failed = upload(&ftp, "/home/a file", b"new", NEW).await;
        assert_eq!(failed, Err(FileFailure::Exists));
    }
    // Nothing is learned from a folder that is refused either way.
    let mut lab = Lab::old();
    lab.refuse = vec![("LIST", "550 Permission denied")];
    let server = lab.start().await;
    let ftp = server.plain().await;
    for tried in 1..3 {
        let failed = listed(&ftp, "/home").await;
        assert_eq!(failed, Err(FileFailure::PermissionDenied));
        assert_eq!(server.received("LIST -a"), tried);
    }
}
#[tokio::test]
async fn a_listed_name_is_never_a_slash() {
    let lab = Lab {
        listing: Some("type=dir; /\r\n"),
        ..Lab::default()
    };
    let ftp = lab.start().await.plain().await;
    let rows = listed(&ftp, "/home").await.unwrap();
    assert!(rows.len() == 1 && !rows[0].usable && rows[0].name != "/");
}
#[tokio::test]
async fn many_links_are_handed_over_in_batches() {
    let row = |i| format!("lrwxrwxrwx 1 7 8 5 Jan 12 2026 l{i} -> /x\r\n");
    let listing: &'static str = (0..1200).map(row).collect::<String>().leak();
    let mut lab = Lab::old();
    lab.listing = Some(listing);
    let server = lab.start().await;
    let ftp = server.plain().await;
    let mut sizes = vec![];
    let mut sink = |rows: Vec<Entry>| {
        sizes.push(rows.len());
        Ok(())
    };
    ftp.list("/home", &mut sink).await.unwrap();
    assert_eq!(sizes, [BATCH, BATCH, 1200 - 2 * BATCH - LINKS, LINKS]);
    assert_eq!(server.received("CWD /home/l"), LINKS);
    // The caller's limit applies while the listing is read.
    let mut sink = |_| Err(FileFailure::TooManyEntries);
    let stopped = ftp.list("/home", &mut sink).await;
    assert_eq!(stopped, Err(FileFailure::TooManyEntries));
    assert_eq!(server.received("CWD /home/l"), LINKS);
}
#[tokio::test]
async fn a_sink_can_end_a_listing() {
    let ftp = Lab::default().start().await.plain().await;
    let mut sink = |_| Err(FileFailure::TooManyEntries);
    let stopped = ftp.list("/home", &mut sink).await;
    assert_eq!(stopped, Err(FileFailure::TooManyEntries));
    assert!(!ftp.closed().await);
}

#[tokio::test]
async fn banners_and_replies_are_free_form_but_bounded() {
    let banner =
        "220-Welcome\r\n\r\n530 not a reply\r\n220-more\r\n  220 indented \u{e9}\r\n220 ready\r\n";
    let server = Lab {
        greeting: banner,
        ..Lab::default()
    }
    .start()
    .await;
    server.plain().await;

    let long: &'static str = format!("220 {}\r\n", "x".repeat(LINE)).leak();
    let many: &'static str = format!("220-\r\n{}220 ok\r\n", "x\r\n".repeat(REPLY_LINES)).leak();
    for greeting in [
        long,
        many,
        "\u{e9}\u{e9} invalid\r\n",
        "22\r\n",
        "999 x\r\n",
        "220x\r\n",
    ] {
        let server = Lab {
            greeting,
            ..Lab::default()
        }
        .start()
        .await;
        let error = server.sign_in().await.unwrap_err();
        assert!(matches!(error, FileFailure::Other(_)));
        assert!(error.to_string().len() < 100);
        assert!(server.log().is_empty());
    }
}
#[tokio::test]
async fn passive_mode_falls_back_and_ignores_the_advertised_address() {
    let server = Lab::refusing(&[("EPSV", "500 Unknown")]).start().await;
    let ftp = server.plain().await;
    // The reply names 192.0.2.99.
    assert_eq!(download(&ftp, "/home/a file").await.unwrap(), b"hello");
    assert_eq!(download(&ftp, "/home/a file").await.unwrap(), b"hello");
    assert_eq!((server.received("EPSV"), server.received("PASV")), (1, 2));

    for reply in ["227 (1,2,3,4,0,0)", "227 (1,2,3,4,999,1)", "227 nothing"] {
        let server = Lab::refusing(&[("EPSV", "500 Unknown"), ("PASV", reply)]);
        let ftp = server.start().await.plain().await;
        assert!(download(&ftp, "/home/a file").await.is_err(), "{reply}");
        assert!(!ftp.closed().await);
    }
}
#[test]
fn passive_replies_are_parsed() {
    assert_eq!(extended_port("229 Ok (|||6446|)"), Some(6446));
    assert_eq!(extended_port("229 Ok (!!!6446!)"), Some(6446));
    for bad in [
        "229 Ok",
        "229 ()",
        "229 (|||0|)",
        "229 (|||70000|)",
        "229 (1111)",
    ] {
        assert_eq!(extended_port(bad), None, "{bad}");
    }
    assert_eq!(passive_port("Mode (1,2,3,4,1,2)."), Some(258));
    assert_eq!(passive_port("Mode 1,2,3,4,1,2"), Some(258));
    assert_eq!(
        quoted_path("257 \"/a \"\"b\"\"\" is"),
        Some("/a \"b\"".into())
    );
    assert_eq!(quoted_path("257 \"/a"), None);
    assert_eq!(quoted_path("257 \"/a//b/\""), Some("/a/b".into()));
    assert_eq!(quoted_path("257 \"//\""), Some("/".into()));
}
#[tokio::test]
async fn a_refused_chmod_turns_the_ability_off() {
    let server = Lab::refusing(&[("SITE", "504 Not implemented")])
        .start()
        .await;
    let ftp = server.plain().await;
    assert!(ftp.can().chmod);
    for _ in 0..2 {
        let error = ftp.chmod("/home/a file", 0o600).await.unwrap_err();
        assert_eq!(error, FileFailure::Unsupported(NO_CHMOD));
        assert!(!ftp.can().chmod);
    }
    assert!(ftp.chmod_listed("/home/a file", 0o600).await.is_err());
    assert_eq!(server.received("SITE"), 1);
    // Uploads go on without it.
    upload(&ftp, "/home/new", b"x", NEW).await.unwrap();

    // A temporary refusal says nothing about the server's abilities.
    let ftp = Lab::refusing(&[("SITE", "450 Busy")])
        .start()
        .await
        .plain()
        .await;
    assert!(ftp.chmod("/home/a file", 0o600).await.is_err());
    assert!(ftp.can().chmod);
}

#[tokio::test]
async fn uploads_never_overwrite_without_consent() {
    let server = Lab::default().start().await;
    let ftp = server.plain().await;
    let failed = upload(&ftp, "/home/a file", b"new", NEW).await;
    assert_eq!(failed, Err(FileFailure::Exists));
    assert_eq!(server.received("STOR"), 0);
    // Every size around a block, and nothing at all.
    for size in [0, 1, BLOCK - 1, BLOCK, BLOCK + 1] {
        let data = vec![7; size];
        upload(&ftp, "/home/sized", &data, Publish::Replace)
            .await
            .unwrap();
        assert_eq!(download(&ftp, "/home/sized").await.unwrap(), data);
    }
    // A link and a folder are never replaced.
    for path in ["/home/alias", "/home/docs"] {
        assert!(upload(&ftp, path, b"new", Publish::Replace).await.is_err());
    }
    server.assert_no_part();
    assert_eq!(ftp.leftover(), None);
}
#[tokio::test]
async fn a_new_upload_keeps_what_the_listing_does_not_show() {
    let odd = "/home/report\u{200e}.pdf";
    let arrows = "lrwxrwxrwx 1 7 8 5 Jan 12 2026 a -> b -> c\r\n";
    let hidden = || Lab {
        no_options: true,
        ..Lab::old()
    };
    let showing = |text| Lab {
        listing: Some(text),
        ..Lab::old()
    };
    let (no_size, size) = (vec![("SIZE", "500 Unknown")], vec![]);
    for (name, lab, refuse) in [
        ("/home/.profile", hidden(), &size),
        // Only a rename tells that it is there.
        ("/home/.profile", hidden(), &no_size),
        (odd, Lab::old(), &size),
        ("/home/a file", showing(GERMAN), &size),
        ("/home/a file", showing(GERMAN), &no_size),
        ("/home/a -> b", showing(arrows), &size),
        // A listing that shows nothing at all.
        ("/home/a file", showing(""), &no_size),
    ] {
        let lab = Lab {
            refuse: refuse.clone(),
            ..lab
        };
        let server = lab.start().await;
        server.lab.store(name, b"old".to_vec());
        server.lab.store("/home/other", b"other".to_vec());
        let ftp = server.plain().await;
        let failed = upload(&ftp, name, b"new", NEW).await;
        assert_eq!(failed, Err(FileFailure::Exists), "{name}");
        let failed = ftp.rename("/home/other", name, false).await;
        assert_eq!(failed, Err(FileFailure::Exists), "{name}");
        assert_eq!(server.lab.node(name), Some(Node::File(b"old".to_vec())));
        // The question left no rename behind.
        assert_eq!((server.received("STOR"), server.received("RNTO")), (0, 0));
    }
    // It may be a link, which SITE CHMOD would follow.
    let server = hidden().start().await;
    server.lab.store("/home/.profile", vec![]);
    let failed = server.plain().await.chmod("/home/.profile", 0o600).await;
    assert_eq!(failed, Err(FileFailure::Unsupported(UNLISTED)));
    assert_eq!(server.received("SITE"), 0);
}
#[tokio::test]
async fn a_new_upload_needs_to_know_that_the_name_is_free() {
    // As vsftpd answers. The listing was understood and does not show the name.
    let vague = ("RNFR /home/new", "550 RNFR command failed.");
    let server = Lab {
        refuse: vec![vague],
        ..Lab::old()
    };
    let server = server.start().await;
    let ftp = server.plain().await;
    upload(&ftp, "/home/new", b"x", NEW).await.unwrap();
    assert_eq!(download(&ftp, "/home/new").await.unwrap(), b"x");

    let unread = "-rw-r--r-- 1 7 8 5 Jan 12 2026 a\r\n-rw-r--r-- 1 7 8 5 Dez 12 2026 new\r\n";
    for (listing, reply) in [
        (Some(unread), "550 RNFR command failed."),
        (Some(GERMAN), "550 RNFR command failed."),
        (None, "502 Unknown command"),
        (None, "450 Busy"),
        (None, "550 Permission denied"),
    ] {
        let lab = Lab {
            listing,
            refuse: vec![("RNFR /home/new", reply)],
            ..Lab::old()
        };
        let server = lab.start().await;
        let ftp = server.plain().await;
        assert!(upload(&ftp, "/home/new", b"x", NEW).await.is_err());
        assert_eq!(server.received("STOR"), 0, "{reply}");
        assert!(!ftp.closed().await);
    }
}
/// Lets something happen while the upload is running.
struct During<F: FnMut() -> io::Result<()>>(F, &'static [u8]);
impl<F: FnMut() -> io::Result<()> + Unpin> AsyncRead for During<F> {
    fn poll_read(
        self: Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
        buffer: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        buffer.put_slice(std::mem::take(&mut this.1));
        if buffer.filled().is_empty() {
            return Poll::Ready((this.0)());
        }
        Poll::Ready(Ok(()))
    }
}
#[tokio::test]
async fn a_file_that_appears_during_an_upload_is_kept() {
    let server = Lab::default().start().await;
    let ftp = server.plain().await;
    let lab = server.lab.clone();
    let mut source = During(
        move || {
            lab.store("/home/late", b"theirs".to_vec());
            Ok(())
        },
        b"ours",
    );
    let failed = ftp
        .write("/home/late", &mut source, NEW, &Meter::default())
        .await;
    assert_eq!(failed, Err(FileFailure::Exists));
    assert_eq!(download(&ftp, "/home/late").await.unwrap(), b"theirs");
    server.assert_no_part();
}
#[tokio::test]
async fn a_cancelled_source_leaves_nothing_behind() {
    let ca = Ca::new();
    let server = encrypted(&ca.issue("localhost")).start().await;
    for ftp in [
        server.plain().await,
        server.secure(&Store::default(), &ca).await.unwrap(),
    ] {
        let mut source = During(|| Err(io::Error::other(FileFailure::Cancelled)), b"part");
        let failed = ftp
            .write(
                "/home/a file",
                &mut source,
                Publish::Replace,
                &Meter::default(),
            )
            .await;
        assert_eq!(failed, Err(FileFailure::Cancelled));
        assert_eq!(download(&ftp, "/home/a file").await.unwrap(), b"hello");
        assert_eq!(ftp.leftover(), None);
        server.assert_no_part();
    }
}
#[tokio::test]
async fn a_dropped_upload_ends_the_session_and_names_its_partial_file() {
    let server = Lab::default().start().await;
    let ftp = server.plain().await;
    let (_open, mut source) = tokio::io::duplex(16);
    let meter = Meter::default();
    let write = ftp.write("/home/slow", &mut source, NEW, &meter);
    let waited = timeout(Duration::from_millis(500), write).await;
    assert!(waited.is_err());
    let part = ftp.leftover().unwrap();
    assert!(part.starts_with("/home/.rs-termix-") && part.ends_with(".part"));
    assert!(ftp.closed().await);
    assert!(ftp.home().await.is_err());
    // The server notices the closed data connection in its own time.
    while !server.names().contains(&part) {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    server.plain().await.remove_file(&part).await.unwrap();
    server.assert_no_part();
}
#[tokio::test]
async fn a_server_that_ends_an_upload_says_why() {
    let ca = Ca::new();
    let mut lab = encrypted(&ca.issue("localhost"));
    lab.quota = Some(1024);
    let server = lab.start().await;
    for ftp in [
        server.plain().await,
        server.secure(&Store::default(), &ca).await.unwrap(),
    ] {
        let failed = upload(&ftp, "/home/a file", &vec![0; 8 << 20], Publish::Replace).await;
        assert_eq!(failed, Err(FileFailure::DiskFull));
        assert_eq!(download(&ftp, "/home/a file").await.unwrap(), b"hello");
        server.assert_no_part();
    }
}
#[tokio::test]
async fn replacing_works_where_a_rename_does_not_overwrite() {
    let lab = Lab {
        keeps_target: true,
        ..Lab::default()
    };
    let server = lab.start().await;
    let ftp = server.plain().await;
    ftp.chmod("/home/a file", 0o600).await.unwrap();
    upload(&ftp, "/home/a file", b"new", Publish::Replace)
        .await
        .unwrap();
    assert_eq!(download(&ftp, "/home/a file").await.unwrap(), b"new");
    assert_eq!(server.lab.mode("/home/a file"), 0o600);
    server.assert_no_part();

    // The rename never works: the original comes back under its name.
    let lab = Lab {
        keeps_part: true,
        ..Lab::default()
    };
    let server = lab.start().await;
    let ftp = server.plain().await;
    let failed = upload(&ftp, "/home/a file", b"new", Publish::Replace).await;
    assert!(matches!(failed, Err(FileFailure::Other(_))));
    assert_eq!(download(&ftp, "/home/a file").await.unwrap(), b"hello");
    server.assert_no_part();

    // It cannot even come back, so the message tells where it is.
    let refuse = [("RNTO /home/a file", "550 Rename failed")];
    let server = Lab::refusing(&refuse).start().await;
    let ftp = server.plain().await;
    let error = upload(&ftp, "/home/a file", b"new", Publish::Replace)
        .await
        .unwrap_err()
        .to_string();
    let aside = server
        .names()
        .into_iter()
        .find(|n| n.ends_with(".bak"))
        .unwrap();
    assert!(error.contains(aside.rsplit('/').next().unwrap()), "{error}");
    let displaced = Some((aside.clone(), "/home/a file".into()));
    assert_eq!((ftp.displaced(), ftp.leftover()), (displaced, None));
    assert_eq!(download(&ftp, &aside).await.unwrap(), b"hello");
}
#[tokio::test]
async fn only_a_file_replaces_a_file() {
    for lab in [Lab::default(), Lab::old()] {
        let server = lab.start().await;
        let ftp = server.plain().await;
        for (from, error) in [
            ("/home/docs", FileFailure::Exists),
            ("/home/current", FileFailure::Exists),
            ("/home/nope", FileFailure::NotFound),
        ] {
            let failed = ftp.rename(from, "/home/a file", true).await;
            assert_eq!(failed, Err(error), "{from}");
        }
        assert_eq!(server.received("RNTO"), 0);
        assert_eq!(download(&ftp, "/home/a file").await.unwrap(), b"hello");
    }
    // A source that cannot be renamed does not move the target either.
    let refuse = [("RNFR /home/.rs-termix-", "550 Failed")];
    let server = Lab::refusing(&refuse).start().await;
    let ftp = server.plain().await;
    assert!(
        upload(&ftp, "/home/a file", b"new", Publish::Replace)
            .await
            .is_err()
    );
    assert_eq!(server.received("RNTO"), 0);
    server.assert_no_part();
}
#[tokio::test]
async fn a_dropped_replacement_tells_where_the_original_is() {
    let lab = Lab {
        keeps_target: true,
        hangs: AtomicBool::new(true),
        ..Lab::default()
    };
    let server = lab.start().await;
    let ftp = server.plain().await;
    let write = upload(&ftp, "/home/a file", b"new", Publish::Replace);
    let waited = timeout(Duration::from_millis(500), write).await;
    assert!(waited.is_err());
    let (aside, path) = ftp.displaced().unwrap();
    assert_eq!(path, "/home/a file");
    let part = ftp.leftover().unwrap();
    assert!(part.ends_with(".part") && aside.ends_with(".bak"));
    let ftp = server.plain().await;
    assert_eq!(ftp.stat(&path, false).await, Ok(None));
    ftp.rename(&aside, &path, false).await.unwrap();
    ftp.remove_file(&part).await.unwrap();
    assert_eq!(download(&ftp, &path).await.unwrap(), b"hello");
    server.assert_no_part();
}
#[tokio::test]
async fn an_old_copy_that_stays_is_named() {
    let lab = Lab {
        keeps_target: true,
        refuse: vec![("DELE", "550 Failed")],
        ..Lab::default()
    };
    let server = lab.start().await;
    let ftp = server.plain().await;
    upload(&ftp, "/home/a file", b"new", Publish::Replace)
        .await
        .unwrap();
    assert_eq!(ftp.displaced(), None);
    let copy = ftp.leftover().unwrap();
    assert!(copy.ends_with(".bak"));
    assert_eq!(download(&ftp, &copy).await.unwrap(), b"hello");
    assert_eq!(download(&ftp, "/home/a file").await.unwrap(), b"new");
}
#[tokio::test]
async fn a_download_without_data_is_not_an_empty_file() {
    let server = Lab::refusing(&[("RETR", "226 Done")]).start().await;
    let ftp = server.plain().await;
    assert!(download(&ftp, "/home/a file").await.is_err());
    assert!(!ftp.closed().await);
}
#[tokio::test]
async fn a_replacement_does_not_widen_permissions() {
    let server = Lab::refusing(&[("SITE", "500 Unknown")]).start().await;
    server
        .lab
        .modes
        .lock()
        .unwrap()
        .insert("/home/a file".into(), 0o600);
    let ftp = server.plain().await;
    let failed = upload(&ftp, "/home/a file", b"new", Publish::Replace).await;
    assert_eq!(failed, Err(FileFailure::Unsupported(MODE_LOST)));
    assert_eq!(download(&ftp, "/home/a file").await.unwrap(), b"hello");
    server.assert_no_part();
}

#[tokio::test]
async fn a_lost_reply_to_a_change_is_unfinished() {
    let server = Lab::refusing(&[("DELE", "nonsense")]).start().await;
    let ftp = server.plain().await;
    let failed = ftp.remove_file("/home/a file").await;
    assert_eq!(failed, Err(FileFailure::Unfinished(None)));
    assert!(ftp.closed().await);
    // The next use fails before anything is sent.
    let before = server.log().len();
    assert!(ftp.remove_file("/home/a file").await.is_err());
    assert_eq!(server.log().len(), before);
}
#[tokio::test]
async fn an_idle_close_is_noticed() {
    let server = Lab::refusing(&[("SIZE", "550 No\r\n421 Timeout")])
        .start()
        .await;
    let ftp = server.plain().await;
    assert!(!ftp.closed().await);
    // The server says goodbye behind the reply.
    assert_eq!(ftp.stat("/home/alias", true).await, Ok(None));
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(ftp.closed().await);
}
#[tokio::test]
async fn unusual_paths_are_never_sent() {
    let server = Lab::default().start().await;
    let ftp = server.plain().await;
    let before = server.log().len();
    for path in [
        "relative",
        "/a\r\nDELE /home/x",
        "/a\0",
        "/a/../b",
        "/./a",
        "/a//b",
        "/a/",
        "//",
        "",
    ] {
        let refused = Err(FileFailure::Unsupported(BAD_PATH));
        assert_eq!(ftp.remove_file(path).await, refused);
    }
    let refused = Err(FileFailure::Unsupported(BAD_PATH));
    assert_eq!(ftp.resolve("a\nb").await, refused);
    assert_eq!(server.log().len(), before);
}

#[tokio::test]
async fn the_password_never_appears_in_errors() {
    let server = Lab::refusing(&[("TYPE", "500 synthetic-Pa55 is odd")])
        .start()
        .await;
    let error = server.sign_in().await.unwrap_err();
    assert!(error.to_string().contains("[redacted] is odd"), "{error}");
    let mut login = server.login(Protocol::Ftp);
    assert!(!format!("{login:?} {error:?}").contains(PASSWORD));
    assert!(!format!("{login:?}").contains("deploy"));

    login.password = "wrong-0ne".to_owned().into();
    let error = Ftp::connect(&login, &Store::default()).await.unwrap_err();
    assert_eq!(error, FileFailure::LoginRejected);
    // Never split into a second command, and refused before connecting.
    let before = server.log().len();
    let bad = "a\r\nDELE /home/x";
    for (username, password) in [("deploy", bad), (bad, PASSWORD)] {
        login.username = username.into();
        login.password = password.to_owned().into();
        let error = Ftp::connect(&login, &Store::default()).await.unwrap_err();
        assert_eq!(error, FileFailure::Unsupported(BAD_LOGIN));
        assert!(!format!("{error} {error:?}").contains("DELE"));
    }
    assert_eq!(server.log().len(), before);
}
#[tokio::test]
async fn plain_ftp_is_its_own_choice() {
    let server = Lab::refusing(&[("USER", "530 Sessions must use encryption.")]);
    let server = server.start().await;
    let error = server.sign_in().await.unwrap_err();
    assert_eq!(error, FileFailure::EncryptionRequired);
    assert_eq!(server.received("AUTH"), 0);
    let plain = server.login(Protocol::Ftp);
    assert!(plain.needs_consent(false) && !plain.needs_consent(true));
    assert!(!server.login(Protocol::Ftps).needs_consent(false));
    let error = Ftp::connect(&server.login(Protocol::Sftp), &Store::default()).await;
    assert!(matches!(error, Err(FileFailure::Unsupported(_))));
}

#[test]
fn replies_are_typed() {
    for (code, text, expected) in [
        (530, "530 Login incorrect", FileFailure::LoginRejected),
        (550, "550 Permission denied.", FileFailure::PermissionDenied),
        (550, "550 No such file or directory", FileFailure::NotFound),
        (550, "550 /x does not exist", FileFailure::NotFound),
        (550, "550 Directory not empty", FileFailure::NotEmpty),
        (550, "550 File exists", FileFailure::Exists),
        (
            550,
            "550 Invalid cross-device link",
            FileFailure::CrossDevice,
        ),
        (552, "552 Exceeded storage", FileFailure::DiskFull),
    ] {
        assert_eq!(refused(code, text), expected);
    }
}
#[test]
fn login_replies_are_typed() {
    for (code, text, expected) in [
        (530, "530 Login incorrect.", FileFailure::LoginRejected),
        (332, "332 Need account", FileFailure::LoginRejected),
        (
            530,
            "530 Non-anonymous sessions must use encryption.",
            FileFailure::EncryptionRequired,
        ),
        (421, "421 TLS is required", FileFailure::EncryptionRequired),
        // The user name says nothing about the server.
        (
            530,
            "530 User ssl-admin cannot log in.",
            FileFailure::LoginRejected,
        ),
        (
            500,
            "500 Unknown command",
            FileFailure::Other("FTP server replied 500 Unknown command".into()),
        ),
    ] {
        assert_eq!(refused_login(code, text, "ssl-admin"), expected, "{text}");
    }
}
#[test]
fn failures_have_stable_codes() {
    for (failure, code) in [
        (FileFailure::EncryptionUnavailable, "encryption-unavailable"),
        (FileFailure::Unfinished(None), "unfinished"),
        (FileFailure::NotEmpty, "not-empty"),
        (FileFailure::CrossDevice, "cross-device"),
    ] {
        assert_eq!(failure.code(), code);
    }
    let certificate = Certificate {
        sha256: "00".into(),
        reason: Reason::WrongName,
    };
    assert_eq!(
        serde_json::to_value(certificate).unwrap(),
        serde_json::json!({"sha256": "00", "reason": "wrong-name"})
    );
}
#[tokio::test]
async fn connection_failures_are_typed() {
    // Rejected before any query is sent.
    let error = connect(("invalid\0name", 21)).await.unwrap_err();
    assert_eq!(error, FileFailure::Dns);
    // Bound but not listening, so no parallel test can take the port.
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let error = connect(socket.local_addr().unwrap()).await.unwrap_err();
    assert_eq!(error, FileFailure::Refused);
}
#[test]
fn operations_can_run_on_any_thread() {
    fn sendable<T: Send>(_: T) {}
    fn check(ftp: &Ftp, login: &Login, store: &Store, sink: Sink<'_>, meter: &Meter) {
        sendable(Ftp::connect(login, store));
        sendable(ftp.list("/", sink));
        sendable(async {
            ftp.read("/", &mut tokio::io::sink(), meter).await?;
            ftp.write("/", &mut tokio::io::empty(), NEW, meter).await
        });
    }
    let _ = check;
}

/// What the client does for the engine, through its trait.
mod behind_the_trait {
    use super::*;
    use crate::files::remote::Remote;

    async fn server_and_remote(lab: Lab) -> (Running, Arc<dyn Remote>) {
        let server = lab.start().await;
        let remote: Arc<dyn Remote> = Arc::new(server.plain().await);
        (server, remote)
    }

    #[tokio::test]
    async fn a_cancelled_upload_leaves_the_original_and_no_partial_file() {
        let (server, remote) = server_and_remote(Lab::default()).await;
        let (mut writer, mut source) = tokio::io::duplex(16);
        writer.write_all(b"half").await.unwrap();
        let meter = Meter::default();
        let cancel = async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            meter.cancel();
        };
        let write = remote.write("/home/a file", &mut source, Publish::Replace, &meter);
        let (written, ()) = tokio::join!(write, cancel);
        assert_eq!(written, Err(FileFailure::Cancelled));
        assert_eq!(meter.leftover(), None);
        server.assert_no_part();
        assert!(!remote.closed().await);
        let kept = Node::File(b"hello".to_vec());
        assert_eq!(server.lab.node("/home/a file"), Some(kept));
    }
    #[tokio::test]
    async fn a_cancelled_download_ends_at_once() {
        let (_server, remote) = server_and_remote(Lab::default()).await;
        // Takes less than the file, and nobody reads.
        let (mut sink, _unread) = tokio::io::duplex(1);
        let meter = Meter::default();
        let cancel = async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            meter.cancel();
        };
        let read = remote.read("/home/a file", &mut sink, &meter);
        let (read, ()) = tokio::join!(read, cancel);
        assert_eq!(read, Err(FileFailure::Cancelled));
    }
    #[tokio::test]
    async fn a_dropped_upload_leaves_its_name_on_the_meter() {
        let (server, remote) = server_and_remote(Lab::default()).await;
        let (_open, mut source) = tokio::io::duplex(16);
        let meter = Meter::default();
        let how = Publish::New { mode: None };
        let write = remote.write("/home/slow", &mut source, how, &meter);
        assert!(timeout(Duration::from_millis(300), write).await.is_err());
        let left = meter.leftover().unwrap();
        assert!(left.disposable(), "{left:?}");
        while !server.names().contains(&left.path) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let other = server.plain().await;
        let other: &dyn Remote = &other;
        other.remove_partial(&left.path).await.unwrap();
        // Gone already is fine; anything else is refused.
        other.remove_partial(&left.path).await.unwrap();
        for path in ["/home/a file", "/home/.rs-termix-0123456789abcdef.bak"] {
            let refused = other.remove_partial(path).await;
            assert!(
                matches!(refused, Err(FileFailure::Unsupported(_))),
                "{path}"
            );
        }
        server.assert_no_part();
    }
    #[tokio::test]
    async fn an_item_the_listing_hides_is_not_replaced_and_says_why() {
        let lab = Lab {
            no_options: true,
            ..Lab::old()
        };
        let server = lab.start().await;
        server.lab.store("/home/.profile", b"old".to_vec());
        let ftp = server.plain().await;
        let unseen = FileFailure::Unsupported(UNSEEN);
        let write = upload(&ftp, "/home/.profile", b"new", Publish::Replace).await;
        assert_eq!(write, Err(unseen.clone()));
        let over = ftp.rename("/home/a file", "/home/.profile", true).await;
        assert_eq!(over, Err(unseen.clone()));
        let from = ftp.rename("/home/.profile", "/home/a file", true).await;
        assert_eq!(from, Err(unseen));
        let new = upload(&ftp, "/home/.profile", b"new", NEW).await;
        assert_eq!(new, Err(FileFailure::Exists));
        assert_eq!(server.received("STOR") + server.received("RNTO"), 0);
        let old = Node::File(b"old".to_vec());
        assert_eq!(server.lab.node("/home/.profile"), Some(old));
        assert!(server.lab.node("/home/a file").is_some());
    }
    #[tokio::test]
    async fn a_stored_pin_is_used_until_it_is_forgotten() {
        let ca = Ca::new();
        let leaf = Ca::new().issue("localhost");
        let server = encrypted(&leaf).start().await;
        let dir = tempfile::tempdir().unwrap();
        let store = rs_termix_core::Store::open(&dir.path().join("t.db"))
            .await
            .unwrap();
        let login = server.login(Protocol::Ftps);
        let connect = || Ftp::start(&login, &store, Some(ca.roots()));
        let refused = untrusted(&leaf, Reason::UnknownIssuer);
        assert_eq!(connect().await.unwrap_err(), refused);
        server.assert_no_account();
        store
            .trust_tls("localhost", server.port, &leaf.sha256)
            .await
            .unwrap();
        connect().await.unwrap();
        let forgotten = store
            .forget_tls("localhost", server.port, &leaf.sha256)
            .await
            .unwrap();
        assert!(forgotten);
        assert_eq!(connect().await.unwrap_err(), refused);
    }
    #[tokio::test]
    async fn a_reply_that_is_not_text_is_refused() {
        let lab = Lab {
            greeting: "éé invalid\r\n",
            ..Lab::default()
        };
        let server = lab.start().await;
        assert!(matches!(server.sign_in().await, Err(FileFailure::Other(_))));
    }
}
