use super::*;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
};
struct Session {
    control: BufReader<TcpStream>,
}
impl Session {
    async fn response(&mut self) -> anyhow::Result<(u16, String)> {
        let mut text = String::new();
        let mut first = None;
        for _ in 0..128 {
            let mut line = Vec::new();
            let n = (&mut self.control)
                .take(4097)
                .read_until(b'\n', &mut line)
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
        self.control.get_mut().write_all(command.as_bytes()).await?;
        self.control.get_mut().write_all(b"\r\n").await?;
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
            anyhow::ensure!(code == 227, "Passive FTP required");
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
        Ok(TcpStream::connect(std::net::SocketAddr::new(peer.ip(), port)).await?)
    }
    async fn read_data(&mut self, command: &str) -> anyhow::Result<Vec<u8>> {
        let data = self.passive().await?;
        let (code, _) = self.command(command).await?;
        anyhow::ensure!(code == 150 || code == 125, "Transfer refused");
        let mut bytes = vec![];
        data.take((LIMIT + 1) as u64)
            .read_to_end(&mut bytes)
            .await?;
        anyhow::ensure!(bytes.len() <= LIMIT, "File too large");
        let (code, _) = self.response().await?;
        anyhow::ensure!(code == 226 || code == 250, "Transfer failed");
        Ok(bytes)
    }
}
pub(super) async fn run(
    host: &rs_termix_core::Host,
    req: &FileRequest,
    bytes: &[u8],
) -> anyhow::Result<FileReply> {
    let stream = TcpStream::connect((host.address.as_str(), host.port)).await?;
    let mut s = Session {
        control: BufReader::new(stream),
    };
    let (code, _) = s.response().await?;
    anyhow::ensure!(code == 220, "FTP unavailable");
    let (code, _) = s.command(&format!("USER {}", host.username)).await?;
    if code == 331 {
        let (code, _) = s.command(&format!("PASS {}", req.password)).await?;
        anyhow::ensure!(code == 230, "Authentication failed");
    } else {
        anyhow::ensure!(code == 230, "Authentication failed");
    }
    let (code, _) = s.command("TYPE I").await?;
    anyhow::ensure!(code == 200, "Binary mode required");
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
            let (code, _) = s.command(&format!("MKD {}", req.path)).await?;
            if code != 257 {
                // MLSD on the requested path must succeed: an existing regular
                // file or missing parent must never be mistaken for a directory.
                s.read_data(&format!("MLSD {}", req.path)).await?;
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
            let (code, _) = s.command(&format!("STOR {}", req.path)).await?;
            anyhow::ensure!(code == 150 || code == 125, "Upload refused");
            data.write_all(bytes).await?;
            data.shutdown().await?;
            drop(data);
            let (code, _) = s.response().await?;
            anyhow::ensure!(code == 226 || code == 250, "Upload failed");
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
        let store = rs_termix_core::Store::open(std::path::Path::new(":memory:"))
            .await
            .unwrap();
        let result = execute(&store, host, req).await;
        if upload && !replace {
            assert!(is_conflict(&result.err().unwrap()));
        } else if upload {
            result.unwrap();
        } else {
            assert_eq!(STANDARD.decode(result.unwrap().data).unwrap(), b"hello");
        }
        server.await.unwrap();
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
        };
        assert!(s.response().await.is_err());
        server.await.unwrap();
    }
}
