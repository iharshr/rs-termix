use axum::extract::ws::{Message, WebSocket};
use futures_util::{SinkExt, StreamExt};
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use rs_termix_core::Host;
use serde::Deserialize;
use std::io::{Read, Write};
use tokio::sync::mpsc;

#[cfg(unix)]
fn ssh_binary() -> &'static str {
    "/usr/bin/ssh"
}
#[cfg(windows)]
fn ssh_binary() -> &'static str {
    r"C:\Windows\System32\OpenSSH\ssh.exe"
}

fn ssh_command(host: &Host) -> anyhow::Result<CommandBuilder> {
    anyhow::ensure!(
        rs_termix_core::valid_address(&host.address)
            && rs_termix_core::valid_username(&host.username)
            && host.port > 0,
        "Invalid profile"
    );
    // Fixed system location avoids PATH hijacking. An empty environment prevents
    // service credentials, tokens, and loader overrides reaching the subprocess.
    let mut cmd = CommandBuilder::new(ssh_binary());
    cmd.env_clear();
    cmd.env("TERM", "xterm-256color");
    #[cfg(unix)]
    cmd.env("PATH", "/usr/bin:/bin");
    #[cfg(windows)]
    {
        cmd.env("SystemRoot", r"C:\Windows");
        cmd.env("WINDIR", r"C:\Windows");
        cmd.env("PATH", r"C:\Windows\System32");
    }
    cmd.args([
        "-F",
        "none",
        "-o",
        "StrictHostKeyChecking=ask",
        "-o",
        "ForwardAgent=no",
        "-o",
        "ClearAllForwardings=yes",
        "-o",
        "PermitLocalCommand=no",
        "-o",
        "EscapeChar=none",
        "-l",
        &host.username,
        "-p",
        &host.port.to_string(),
        "--",
        &host.address,
    ]);
    Ok(cmd)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Resize {
    cols: u16,
    rows: u16,
}
enum Input {
    Bytes(Vec<u8>),
    Resize(Resize),
}

pub async fn run(mut socket: WebSocket, host: Host) {
    let started = (|| -> anyhow::Result<_> {
        let pair = native_pty_system().openpty(PtySize {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
        })?;
        let reader = pair.master.try_clone_reader()?;
        let writer = pair.master.take_writer()?;
        let child = pair.slave.spawn_command(ssh_command(&host)?)?;
        drop(pair.slave);
        Ok((pair.master, child, reader, writer))
    })();
    let Ok((master, mut child, mut reader, mut writer)) = started else {
        let _ = socket
            .send(Message::Binary(
                b"\r\nUnable to start SSH terminal.\r\n".to_vec().into(),
            ))
            .await;
        let _ = socket.close().await;
        return;
    };
    let (output_tx, mut output_rx) = mpsc::channel::<Vec<u8>>(16);
    let read_task = tokio::task::spawn_blocking(move || {
        let mut buf = [0; 8192];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if output_tx.blocking_send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
            }
        }
    });
    let (input_tx, mut input_rx) = mpsc::channel::<Input>(16);
    let write_task = tokio::task::spawn_blocking(move || {
        while let Some(input) = input_rx.blocking_recv() {
            let result = match input {
                Input::Bytes(bytes) => writer.write_all(&bytes).and_then(|_| writer.flush()),
                Input::Resize(size) => master
                    .resize(PtySize {
                        rows: size.rows,
                        cols: size.cols,
                        pixel_width: 0,
                        pixel_height: 0,
                    })
                    .map_err(std::io::Error::other),
            };
            if result.is_err() {
                break;
            }
        }
    });
    let (mut sink, mut stream) = socket.split();
    loop {
        tokio::select! {
            output = output_rx.recv() => match output {
                Some(bytes) => if !matches!(tokio::time::timeout(std::time::Duration::from_secs(5), sink.send(Message::Binary(bytes.into()))).await, Ok(Ok(()))) { break; },
                None => break,
            },
            input = stream.next() => match input {
                Some(Ok(Message::Binary(bytes))) if bytes.len() <= 65536 => {
                    if input_tx.try_send(Input::Bytes(bytes.to_vec())).is_err() { break; }
                },
                Some(Ok(Message::Text(text))) if text.len() <= 128 => {
                    let Ok(size) = serde_json::from_str::<Resize>(&text) else { break; };
                    if size.cols == 0 || size.rows == 0 || size.cols > 1000 || size.rows > 1000 { break; }
                    if input_tx.try_send(Input::Resize(size)).is_err() { break; }
                },
                Some(Ok(Message::Ping(bytes))) => { if !matches!(tokio::time::timeout(std::time::Duration::from_secs(5), sink.send(Message::Pong(bytes))).await, Ok(Ok(()))) { break; } },
                Some(Ok(Message::Pong(_))) => {},
                _ => break,
            }
        }
    }
    // Drop queued I/O and stop the child before joining blocking PTY tasks.
    drop(input_tx);
    drop(output_rx);
    let _ = tokio::time::timeout(std::time::Duration::from_secs(1), sink.close()).await;
    let _ = tokio::task::spawn_blocking(move || {
        stop_child(&mut *child);
    })
    .await;
    let _ = read_task.await;
    let _ = write_task.await;
}

fn stop_child(child: &mut dyn portable_pty::Child) {
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    #[test]
    fn local_child_is_killed_and_reaped() {
        let pair = native_pty_system()
            .openpty(PtySize {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            })
            .unwrap();
        let mut cmd = CommandBuilder::new("/bin/sleep");
        cmd.arg("30");
        let mut child = pair.slave.spawn_command(cmd).unwrap();
        stop_child(&mut *child);
        assert!(child.try_wait().unwrap().is_some());
    }
    #[test]
    fn fixed_binary_and_empty_environment() {
        let h = Host {
            id: "test".into(),
            name: "test".into(),
            address: "example.invalid".into(),
            port: 22,
            username: "root".into(),
            folder: String::new(),
            tags: vec![],
            pinned: false,
        };
        let cmd = ssh_command(&h).unwrap();
        assert_eq!(
            cmd.get_env("TERM"),
            Some(std::ffi::OsStr::new("xterm-256color"))
        );
        assert!(cmd.get_env("OPENAI_API_KEY").is_none());
        assert!(cmd.get_env("LD_PRELOAD").is_none());
        assert_eq!(cmd.get_argv()[0], ssh_binary());
        assert_eq!(cmd.get_argv().last().unwrap(), "example.invalid");
        let mut invalid = h;
        invalid.address = "user@host".into();
        assert!(ssh_command(&invalid).is_err());
    }
}
