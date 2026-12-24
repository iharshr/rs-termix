use super::*;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::{Child, ChildStdin, ChildStdout, Command},
};
struct Session {
    child: Child,
    input: ChildStdin,
    output: ChildStdout,
    id: u32,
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
    fn attrs(&mut self) -> anyhow::Result<(u64, u32)> {
        let flags = self.num()?;
        anyhow::ensure!(flags & !0x8000000f == 0, "Unknown attrs");
        let size = if flags & 1 != 0 {
            u64::from_be_bytes(self.take(8)?.try_into()?)
        } else {
            0
        };
        if flags & 2 != 0 {
            self.take(8)?;
        }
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
        Ok((size, mode & 0o170000))
    }
}
impl Session {
    async fn send(&mut self, b: &[u8]) -> anyhow::Result<()> {
        self.input.write_u32(b.len() as u32).await?;
        self.input.write_all(b).await?;
        self.input.flush().await?;
        Ok(())
    }
    async fn receive(&mut self) -> anyhow::Result<Vec<u8>> {
        let n = self.output.read_u32().await? as usize;
        anyhow::ensure!((1..=1024 * 1024).contains(&n), "Invalid packet");
        let mut b = vec![0; n];
        self.output.read_exact(&mut b).await?;
        Ok(b)
    }
    async fn call(&mut self, kind: u8, body: Vec<u8>) -> anyhow::Result<(u8, Vec<u8>)> {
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
        Ok((b[0], b[5..].to_vec()))
    }
    async fn path(&mut self, kind: u8, path: &str) -> anyhow::Result<(u8, Vec<u8>)> {
        let mut b = vec![];
        string(&mut b, path.as_bytes());
        self.call(kind, b).await
    }
}
fn status(kind: u8, b: &[u8]) -> anyhow::Result<u32> {
    anyhow::ensure!(kind == 101, "Unexpected reply");
    Cursor(b).num()
}
fn success(kind: u8, b: &[u8]) -> anyhow::Result<()> {
    anyhow::ensure!(status(kind, b)? == 0, "Remote operation failed");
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
        anyhow::ensure!(status(kind, &body)? == 2, "Cannot check destination");
        return Ok(candidate);
    }
    anyhow::bail!("No available copy name")
}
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
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let mut child = cmd.spawn()?;
    let input = child.stdin.take().unwrap();
    let output = child.stdout.take().unwrap();
    let mut s = Session {
        child,
        input,
        output,
        id: 0,
    };
    operate(&mut s, req, bytes).await
}
async fn operate(s: &mut Session, req: &FileRequest, bytes: &[u8]) -> anyhow::Result<FileReply> {
    s.send(&[1, 0, 0, 0, 3]).await?;
    let version = s.receive().await?;
    anyhow::ensure!(
        version.len() >= 5 && version[0] == 2 && version[1..5] == [0, 0, 0, 3],
        "SFTP v3 required"
    );
    let mut reply = FileReply::default();
    match req.action.as_str() {
        "mkdir" => {
            let mut b = vec![];
            string(&mut b, req.path.as_bytes());
            u32b(&mut b, 0);
            let (k, b) = s.call(14, b).await?;
            if success(k, &b).is_err() {
                // LSTAT: never merge a dropped directory into a remote symlink.
                let (k, b) = s.path(7, &req.path).await?;
                anyhow::ensure!(
                    k == 105 && Cursor(&b).attrs()?.1 == 0o040000,
                    "Cannot create directory"
                );
            }
        }
        "list" => {
            let (k, b) = s.path(11, &req.path).await?;
            anyhow::ensure!(k == 102, "Cannot open directory");
            let handle = Cursor(&b).string()?.to_vec();
            loop {
                let mut b = vec![];
                string(&mut b, &handle);
                let (k, b) = s.call(12, b).await?;
                if k == 101 {
                    anyhow::ensure!(status(k, &b)? == 1, "Cannot list directory");
                    break;
                }
                anyhow::ensure!(k == 104, "Invalid listing");
                let mut c = Cursor(&b);
                let count = c.num()?;
                anyhow::ensure!(
                    count <= 10000 && reply.entries.len() + count as usize <= 10000,
                    "Directory too large"
                );
                for _ in 0..count {
                    let name = String::from_utf8(c.string()?.to_vec())?;
                    c.string()?;
                    let (size, mode) = c.attrs()?;
                    let directory = mode == 0o040000;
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
            success(k, &b)?;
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
            if upload && !copy {
                let (k, b) = s.path(7, &req.path).await?;
                if k == 105 {
                    anyhow::ensure!(
                        Cursor(&b).attrs()?.1 == 0o100000,
                        "Only regular files can be replaced"
                    );
                    if !req.replace {
                        return Err(Conflict.into());
                    }
                } else {
                    anyhow::ensure!(
                        !req.replace && status(k, &b)? == 2,
                        "Cannot check destination"
                    );
                }
            }
            let mut b = vec![];
            string(&mut b, destination.as_bytes());
            u32b(
                &mut b,
                if upload {
                    2 | if req.replace { 16 } else { 8 | 32 }
                } else {
                    1
                },
            );
            u32b(&mut b, 0);
            let (k, b) = s.call(3, b).await?;
            anyhow::ensure!(k == 102, "Cannot open file");
            let handle = Cursor(&b).string()?.to_vec();
            let mut offset = 0u64;
            let mut data = vec![];
            loop {
                let mut b = vec![];
                string(&mut b, &handle);
                b.extend(offset.to_be_bytes());
                if upload {
                    if offset as usize >= bytes.len() {
                        break;
                    }
                    let end = (offset as usize + 32768).min(bytes.len());
                    string(&mut b, &bytes[offset as usize..end]);
                    let (k, b) = s.call(6, b).await?;
                    success(k, &b)?;
                    offset = end as u64;
                } else {
                    u32b(&mut b, 32768);
                    let (k, b) = s.call(5, b).await?;
                    if k == 101 {
                        anyhow::ensure!(status(k, &b)? == 1, "Read failed");
                        break;
                    }
                    anyhow::ensure!(k == 103, "Invalid data");
                    let chunk = Cursor(&b).string()?.to_vec();
                    anyhow::ensure!(
                        !chunk.is_empty() && data.len() + chunk.len() <= LIMIT,
                        "File too large"
                    );
                    offset += chunk.len() as u64;
                    data.extend(chunk);
                }
            }
            let mut b = vec![];
            string(&mut b, &handle);
            let (k, b) = s.call(4, b).await?;
            success(k, &b)?;
            if !upload {
                reply.data = STANDARD.encode(data);
            }
            reply.saved_path = copy_destination;
        }
        _ => unreachable!(),
    }
    s.child.kill().await?;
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
    async fn local(req: &FileRequest, bytes: &[u8]) -> anyhow::Result<FileReply> {
        let mut child = Command::new("/usr/libexec/openssh/sftp-server")
            .env_clear()
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let input = child.stdin.take().unwrap();
        let output = child.stdout.take().unwrap();
        operate(
            &mut Session {
                child,
                input,
                output,
                id: 0,
            },
            req,
            bytes,
        )
        .await
    }
    #[tokio::test]
    async fn files_local_sftp_roundtrip_and_exclusive_create() {
        // No SSH process, user configuration, real credentials or network connection.
        if !std::path::Path::new("/usr/libexec/openssh/sftp-server").is_file() {
            return;
        }
        let root = std::env::temp_dir().join(format!("rs-termix-sftp-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let mut req = FileRequest {
            host_id: "synthetic".into(),
            address: "127.0.0.1".into(),
            port: 22,
            username: "test".into(),
            protocol: "sftp".into(),
            password: String::new(),
            action: "mkdir".into(),
            path: root.join("folder").to_string_lossy().into(),
            data: String::new(),
            replace: false,
        };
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
        local(&req, b"replacement").await.unwrap();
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
