use super::*;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
};
struct Session {
    control: BufReader<TcpStream>,
    /// Never repeat it back, even if the server echoes it.
    password: String,
}
fn refused(code: u16, text: &str) -> FileFailure {
    let lower = text.to_ascii_lowercase();
    match code {
        332 | 530 => FileFailure::LoginRejected,
        452 | 552 => FileFailure::DiskFull,
        450 | 550 | 553 if lower.contains("denied") || lower.contains("permission") => {
            FileFailure::PermissionDenied
        }
        450 | 550 | 553 if lower.contains("no such") || lower.contains("not found") => {
            FileFailure::NotFound
        }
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
async fn connect(address: impl tokio::net::ToSocketAddrs) -> anyhow::Result<TcpStream> {
    // Resolve separately: lookup errors have no portable kind to recognize.
    let addresses: Vec<_> = within(IDLE, tokio::net::lookup_host(address))
        .await
        .map_err(|e| {
            if e.is::<FileFailure>() {
                e
            } else {
                FileFailure::Dns.into()
            }
        })?
        .collect();
    within(IDLE, TcpStream::connect(&addresses[..]))
        .await
        .map_err(|e| match e.downcast_ref::<std::io::Error>() {
            Some(io) => FileFailure::from_connect(io).into(),
            None => e,
        })
}
impl Session {
    fn without_password(&self, text: &str) -> String {
        if self.password.is_empty() {
            text.to_owned()
        } else {
            text.replace(&self.password, "[redacted]")
        }
    }
    fn refused(&self, code: u16, text: &str) -> FileFailure {
        refused(code, &self.without_password(text))
    }
    /// Explain a broken data connection: a server that gives up on a transfer
    /// closes it and says why on the control connection.
    async fn interrupted(&mut self, error: anyhow::Error) -> anyhow::Error {
        if !error.is::<std::io::Error>() {
            return error;
        }
        match tokio::time::timeout(Duration::from_secs(10), self.response()).await {
            Ok(Ok((code @ 400.., text))) => self.refused(code, &text).into(),
            _ => error,
        }
    }
    async fn response(&mut self) -> anyhow::Result<(u16, String)> {
        let mut text = String::new();
        let mut first = None;
        for _ in 0..128 {
            let mut line = Vec::new();
            let n = within(
                IDLE,
                (&mut self.control).take(4097).read_until(b'\n', &mut line),
            )
            .await?;
            anyhow::ensure!(n > 0 && n <= 4096, "Invalid FTP reply");
            let line = String::from_utf8(line)?;
            anyhow::ensure!(
                line.len() >= 4 && line.as_bytes()[..3].iter().all(u8::is_ascii_digit),
                "Invalid FTP reply"
            );
            let code = line[..3].parse::<u16>()?;
            let expected = *first.get_or_insert(code);
            let done = code == expected && line.as_bytes()[3] == b' ';
            text.push_str(&line);
            if done {
                return Ok((expected, text));
            }
        }
        anyhow::bail!("FTP reply too large")
    }
    async fn command(&mut self, command: &str) -> anyhow::Result<(u16, String)> {
        anyhow::ensure!(!command.contains(['\r', '\n']), "Invalid FTP command");
        let control = self.control.get_mut();
        within(IDLE, async {
            control.write_all(command.as_bytes()).await?;
            control.write_all(b"\r\n").await
        })
        .await?;
        self.response().await
    }
    async fn passive(&mut self) -> anyhow::Result<TcpStream> {
        let peer = self.control.get_ref().peer_addr()?;
        let (code, text) = self.command("EPSV").await?;
        let port = if code == 229 {
            let body = text
                .split('(')
                .nth(1)
                .and_then(|s| s.split(')').next())
                .ok_or_else(|| anyhow::anyhow!("Invalid EPSV"))?;
            let sep = body
                .chars()
                .next()
                .ok_or_else(|| anyhow::anyhow!("Invalid EPSV"))?;
            body.split(sep)
                .nth(3)
                .ok_or_else(|| anyhow::anyhow!("Invalid EPSV"))?
                .parse::<u16>()?
        } else {
            let (code, text) = self.command("PASV").await?;
            if code != 227 {
                return Err(self.refused(code, &text).into());
            }
            let body = text
                .split('(')
                .nth(1)
                .and_then(|s| s.split(')').next())
                .ok_or_else(|| anyhow::anyhow!("Invalid PASV"))?;
            let values = body
                .split(',')
                .map(str::parse::<u8>)
                .collect::<Result<Vec<_>, _>>()?;
            anyhow::ensure!(values.len() == 6, "Invalid PASV");
            u16::from(values[4]) * 256 + u16::from(values[5])
        };
        anyhow::ensure!(port > 0, "Invalid data port");
        connect(std::net::SocketAddr::new(peer.ip(), port)).await
    }
    async fn read_data(&mut self, command: &str) -> anyhow::Result<Vec<u8>> {
        let mut data = self.passive().await?;
        let (code, text) = self.command(command).await?;
        if code != 150 && code != 125 {
            return Err(self.refused(code, &text).into());
        }
        let mut bytes = vec![];
        let mut chunk = vec![0; 32768];
        loop {
            let n = match within(IDLE, data.read(&mut chunk)).await {
                Ok(n) => n,
                Err(error) => {
                    drop(data);
                    return Err(self.interrupted(error).await);
                }
            };
            if n == 0 {
                break;
            }
            anyhow::ensure!(bytes.len() + n <= LIMIT, FileFailure::TooLarge);
            bytes.extend_from_slice(&chunk[..n]);
        }
        drop(data);
        self.completed().await?;
        Ok(bytes)
    }
    async fn completed(&mut self) -> anyhow::Result<()> {
        let (code, text) = self.response().await?;
        if code != 226 && code != 250 {
            return Err(self.refused(code, &text).into());
        }
        Ok(())
    }
}
pub(super) async fn run(
    host: &rs_termix_core::Host,
    req: &FileRequest,
    bytes: &[u8],
) -> anyhow::Result<FileReply> {
    let stream = connect((host.address.as_str(), host.port)).await?;
    let mut s = Session {
        control: BufReader::new(stream),
        password: req.password.clone(),
    };
    let (code, text) = s.response().await?;
    if code != 220 {
        return Err(s.refused(code, &text).into());
    }
    let (mut code, mut text) = s.command(&format!("USER {}", host.username)).await?;
    if code == 331 {
        (code, text) = s.command(&format!("PASS {}", req.password)).await?;
    }
    match code {
        230 => {}
        _ => return Err(refused_login(code, &s.without_password(&text), &host.username).into()),
    }
    let (code, text) = s.command("TYPE I").await?;
    if code != 200 {
        return Err(s.refused(code, &text).into());
    }
    let mut reply = FileReply::default();
    match req.action.as_str() {
        "list" => {
            let bytes = s.read_data(&format!("MLSD {}", req.path)).await?;
            let text = String::from_utf8(bytes)?;
            for line in text.lines() {
                let (facts, name) = line
                    .split_once(' ')
                    .ok_or_else(|| anyhow::anyhow!("Invalid listing"))?;
                let name = name.to_string();
                let mut directory = false;
                let mut size = 0;
                let mut skip = false;
                for fact in facts.split(';') {
                    if let Some((key, value)) = fact.split_once('=') {
                        match key.to_ascii_lowercase().as_str() {
                            "type" => {
                                directory = value.eq_ignore_ascii_case("dir");
                                skip = value.eq_ignore_ascii_case("cdir")
                                    || value.eq_ignore_ascii_case("pdir");
                            }
                            "size" => size = value.parse()?,
                            _ => {}
                        }
                    }
                }
                if skip {
                    continue;
                }
                anyhow::ensure!(
                    !name.is_empty()
                        && !name.contains('/')
                        && !name.chars().any(char::is_control)
                        && reply.entries.len() < 10000,
                    "Invalid listing"
                );
                reply.entries.push(FileEntry {
                    name,
                    directory,
                    size,
                });
            }
        }
        "mkdir" => {
            let (code, text) = s.command(&format!("MKD {}", req.path)).await?;
            if code != 257 {
                // MLSD on the requested path must succeed: an existing regular
                // file or missing parent must never be mistaken for a directory.
                // If it fails, the MKD reply says why creation was refused.
                s.read_data(&format!("MLSD {}", req.path))
                    .await
                    .map_err(|_| s.refused(code, &text))?;
            }
        }
        "download" => {
            reply.data = STANDARD.encode(s.read_data(&format!("RETR {}", req.path)).await?)
        }
        "upload" => {
            // FTP STOR has no exclusive-create operation. A check then STOR races with other
            // clients, so refusing this mode is required to guarantee no silent overwrite.
            if !req.replace {
                return Err(Conflict.into());
            }
            let mut data = s.passive().await?;
            let (code, text) = s.command(&format!("STOR {}", req.path)).await?;
            if code != 150 && code != 125 {
                return Err(s.refused(code, &text).into());
            }
            let sent = async {
                for chunk in bytes.chunks(32768) {
                    within(IDLE, data.write_all(chunk)).await?;
                }
                within(IDLE, data.shutdown()).await
            }
            .await;
            drop(data);
            if let Err(error) = sent {
                return Err(s.interrupted(error).await);
            }
            s.completed().await?;
        }
        _ => unreachable!(),
    }
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn passive_download_ignores_advertised_address() {
        exercise_transfer("download", false).await;
    }
    #[tokio::test]
    async fn upload_requires_explicit_consent_before_stor() {
        exercise_transfer("upload", false).await;
        exercise_transfer("upload", true).await;
    }
    async fn exercise_transfer(action: &'static str, replace: bool) {
        let upload = action == "upload";
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut control = BufReader::new(stream);
            control.get_mut().write_all(b"220 test\r\n").await.unwrap();
            let mut data_listener = None;
            for (expected, response) in [
                ("USER test", "331 Password\r\n"),
                ("PASS synthetic", "230 OK\r\n"),
                ("TYPE I", "200 OK\r\n"),
                ("EPSV", "500 Unsupported\r\n"),
                ("PASV", ""),
                (
                    if upload { "STOR /hello" } else { "RETR /hello" },
                    "150 Ready\r\n",
                ),
            ] {
                let mut line = String::new();
                control.read_line(&mut line).await.unwrap();
                if expected == "EPSV" && upload && !replace {
                    assert!(line.is_empty(), "No data channel before confirmation");
                    return;
                }
                assert_eq!(line.trim_end(), expected);
                if expected == "PASV" {
                    let data = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                    let p = data.local_addr().unwrap().port();
                    control
                        .get_mut()
                        .write_all(
                            format!("227 Passive (192,0,2,99,{},{})\r\n", p / 256, p % 256)
                                .as_bytes(),
                        )
                        .await
                        .unwrap();
                    data_listener = Some(data);
                } else {
                    control
                        .get_mut()
                        .write_all(response.as_bytes())
                        .await
                        .unwrap();
                }
            }
            let (mut stream, _) = data_listener.unwrap().accept().await.unwrap();
            if upload {
                let mut data = vec![];
                stream.read_to_end(&mut data).await.unwrap();
                assert_eq!(data, b"hello");
            } else {
                stream.write_all(b"hello").await.unwrap();
            }
            stream.shutdown().await.unwrap();
            drop(stream);
            control.get_mut().write_all(b"226 Done\r\n").await.unwrap();
        });
        let host = rs_termix_core::Host {
            id: "test".into(),
            name: "test".into(),
            address: "127.0.0.1".into(),
            username: "test".into(),
            port,
            folder: String::new(),
            tags: vec![],
            pinned: false,
        };
        let req = FileRequest {
            host_id: host.id.clone(),
            address: host.address.clone(),
            username: host.username.clone(),
            port,
            protocol: "ftp".into(),
            password: "synthetic".into(),
            action: action.into(),
            path: "/hello".into(),
            data: if upload {
                STANDARD.encode(b"hello")
            } else {
                String::new()
            },
            replace,
        };
        let lab = crate::ssh::testing::Lab::new(crate::ssh::testing::options()).await;
        let result = execute_with(&lab.engine, host, req).await;
        if upload && !replace {
            assert!(is_conflict(&result.err().unwrap()));
        } else if upload {
            result.unwrap();
        } else {
            assert_eq!(STANDARD.decode(result.unwrap().data).unwrap(), b"hello");
        }
        server.await.unwrap();
    }
    #[test]
    fn replies_are_typed() {
        for (code, text, expected) in [
            (530, "530 Login incorrect", FileFailure::LoginRejected),
            (550, "550 Permission denied.", FileFailure::PermissionDenied),
            (550, "550 No such file or directory", FileFailure::NotFound),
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
    #[tokio::test]
    async fn failed_lookup_is_reported_as_dns() {
        // Rejected before any query is sent.
        let error = connect(("invalid\0name", 21)).await.unwrap_err();
        assert_eq!(error.downcast_ref(), Some(&FileFailure::Dns));
    }
    #[tokio::test]
    async fn aborted_upload_reports_the_control_reply() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut control = BufReader::new(stream);
            control.get_mut().write_all(b"220 test\r\n").await.unwrap();
            let data = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let passive = format!("229 Ok (|||{}|)", data.local_addr().unwrap().port());
            for response in ["230 OK", "200 OK", passive.as_str(), "150 Ready"] {
                let mut line = String::new();
                control.read_line(&mut line).await.unwrap();
                let response = format!("{response}\r\n");
                control
                    .get_mut()
                    .write_all(response.as_bytes())
                    .await
                    .unwrap();
            }
            let (mut stream, _) = data.accept().await.unwrap();
            stream.read_exact(&mut [0; 1024]).await.unwrap();
            drop(stream);
            control
                .get_mut()
                .write_all(b"552 Quota exceeded\r\n")
                .await
                .unwrap();
            // Keep the control connection open until the client has gone.
            let _ = control.read_line(&mut String::new()).await;
        });
        let host = rs_termix_core::Host {
            id: "test".into(),
            name: "test".into(),
            address: "127.0.0.1".into(),
            username: "test".into(),
            port,
            folder: String::new(),
            tags: vec![],
            pinned: false,
        };
        let req = FileRequest {
            host_id: host.id.clone(),
            address: host.address.clone(),
            username: host.username.clone(),
            port,
            protocol: "ftp".into(),
            password: String::new(),
            action: "upload".into(),
            path: "/large".into(),
            data: String::new(),
            replace: true,
        };
        let error = run(&host, &req, &vec![0; LIMIT]).await.err().unwrap();
        assert_eq!(error.downcast_ref(), Some(&FileFailure::DiskFull));
        server.await.unwrap();
    }
    #[tokio::test]
    async fn refused_connection_is_reported() {
        // Bound but not listening, so no parallel test can take the port.
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let addr = socket.local_addr().unwrap();
        let error = connect(addr).await.unwrap_err();
        assert_eq!(error.downcast_ref(), Some(&FileFailure::Refused));
    }
    #[tokio::test]
    async fn malformed_unicode_reply_is_rejected_without_panic() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            stream.write_all("éé invalid\r\n".as_bytes()).await.unwrap();
        });
        let mut s = Session {
            control: BufReader::new(TcpStream::connect(addr).await.unwrap()),
            password: String::new(),
        };
        assert!(s.response().await.is_err());
        server.await.unwrap();
    }
}
