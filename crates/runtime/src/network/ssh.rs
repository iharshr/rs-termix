//! A foreground OpenSSH child per forward. Never inherit user configuration,
//! open a PTY, or pass arbitrary options from a saved profile.
use super::{NetworkKind, NetworkSpec, Outcome, Status, address, oneshot, watch};
use crate::terminal;
use std::{process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader},
    process::Command,
};

fn command(spec: &NetworkSpec, identity: Option<&crate::identity::Identity>) -> Command {
    let host = spec.host.as_ref().expect("validated SSH profile");
    let mut bind = format!("127.0.0.1:{}", spec.listen_port);
    let flag = match spec.kind {
        NetworkKind::Local => "-L",
        NetworkKind::Remote => "-R",
        NetworkKind::Dynamic => "-D",
        NetworkKind::Openconnect | NetworkKind::Openvpn => unreachable!("not an SSH profile"),
    };
    if spec.kind != NetworkKind::Dynamic {
        bind.push_str(&format!(":{}:{}", address(&spec.target), spec.target_port));
    }
    let mut cmd = Command::new(terminal::ssh_binary());
    cmd.env_clear()
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(socket) = std::env::var_os("SSH_AUTH_SOCK") {
        cmd.env("SSH_AUTH_SOCK", socket);
    }
    #[cfg(unix)]
    cmd.env("PATH", "/usr/bin:/bin");
    #[cfg(windows)]
    cmd.env("SystemRoot", r"C:\Windows")
        .env("WINDIR", r"C:\Windows")
        .env("PATH", r"C:\Windows\System32")
        .creation_flags(0x08000000); // CREATE_NO_WINDOW
    cmd.args(crate::identity::flags(identity)).args([
        "-F",
        "none",
        "-N",
        "-T",
        "-v",
        "-oBatchMode=yes",
        "-oStrictHostKeyChecking=yes",
        "-oUpdateHostKeys=no",
        "-oForwardAgent=no",
        "-oPermitLocalCommand=no",
        "-oEscapeChar=none",
        "-oConnectTimeout=12",
        "-oServerAliveInterval=15",
        "-oServerAliveCountMax=3",
        "-oExitOnForwardFailure=yes",
        flag,
        &bind,
        "-p",
        &host.port.to_string(),
        "-l",
        &host.username,
        "--",
        &host.address,
    ]);
    cmd
}

const EXIT: &str = "SSH disconnected. Check the host, credentials and forwarding policy.";
const UNCONFIRMED: &str =
    "OpenSSH did not confirm the requested forward. Check the host and client version.";

// Wait for OpenSSH's own setup diagnostics before reporting readiness.
// Probing the requested port could hit an unrelated service.
// Bound all startup output, discard it once ready, and never show raw stderr.
async fn supervise(
    stderr: impl AsyncRead + Unpin,
    spec: &NetworkSpec,
    status: &watch::Sender<Status>,
) -> Outcome {
    let mut reader = BufReader::new(stderr);
    let mut limited = (&mut reader).take(256 * 1024);
    let mut line = Vec::new();
    let local = format!(
        "debug1: Local forwarding listening on 127.0.0.1 port {}.",
        spec.listen_port
    );
    let remote = format!(
        "debug1: remote forward success for: listen 127.0.0.1:{},",
        spec.listen_port
    );
    let mut listening = false;
    let mut reason = EXIT;
    let timeout = tokio::time::sleep(Duration::from_secs(25));
    tokio::pin!(timeout);
    loop {
        line.clear();
        let n = tokio::select! {
            _ = &mut timeout => return Err(UNCONFIRMED),
            read = limited.read_until(b'\n', &mut line) => read.map_err(|_|EXIT)?,
        };
        if n == 0 {
            return Err(reason);
        }
        let s = std::str::from_utf8(&line).unwrap_or("").trim_end();
        if s.contains("Host key verification failed")
            || s.contains("REMOTE HOST IDENTIFICATION HAS CHANGED")
        {
            reason = "SSH host key missing or changed. Verify the host fingerprint independently.";
        } else if s.contains("Permission denied") {
            reason = "SSH authentication failed. Use an authorized noninteractive key or agent.";
        } else if s.contains("Address already in use")
            || s.contains("port forwarding failed")
            || s.contains("Could not request local forwarding")
        {
            reason = "Listener unavailable. Check for a port conflict or server forwarding restrictions.";
        }
        if spec.kind == NetworkKind::Remote {
            if s.starts_with(&remote) {
                break;
            }
        } else if s == local {
            listening = true;
        } else if listening && s == "debug1: Entering interactive session." {
            break;
        }
    }
    status.send_replace(Status::Running);
    let _ = tokio::io::copy(&mut reader, &mut tokio::io::sink()).await;
    Err(EXIT)
}

pub(super) async fn run(
    spec: &NetworkSpec,
    status: &watch::Sender<Status>,
    mut cancel: oneshot::Receiver<()>,
    store: &rs_termix_core::Store,
) -> Outcome {
    if cancel.try_recv().is_ok() {
        return Ok(());
    }
    let identity = crate::identity::resolve(store, spec.host.as_ref().ok_or(EXIT)?)
        .await
        .map_err(|_| "SSH key unavailable. Review the saved host and its private key.")?;
    let mut child = command(spec, identity.as_ref())
        .spawn()
        .map_err(|_| "Unable to launch system OpenSSH.")?;
    let stderr = child.stderr.take().ok_or(EXIT)?;
    let result = tokio::select! {
        biased;
        _ = cancel => Ok(()),
        outcome = supervise(stderr, spec, status) => outcome,
    };
    // Always reap on cancellation, startup timeout, EOF or an unexpected exit.
    let _ = child.start_kill();
    child
        .wait()
        .await
        .map_err(|_| "Unable to confirm that OpenSSH exited.")?;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn spec(kind: &str) -> NetworkSpec {
        let mut value = json!({
            "kind":kind, "name":"Synthetic",
            "host":{"id":uuid::Uuid::new_v4().to_string(),"address":"host.invalid","username":"demo","port":2222},
            "listenPort":8080
        });
        if kind != "dynamic" {
            value["target"] = json!("2001:db8::1");
            value["targetPort"] = json!(443);
        }
        let spec: NetworkSpec = serde_json::from_value(value).unwrap();
        spec.validate().unwrap();
        spec
    }

    #[test]
    fn forward_args_pin_source_and_isolate_ssh_options() {
        for (kind, flag, bind) in [
            ("local", "-L", "127.0.0.1:8080:[2001:db8::1]:443"),
            ("remote", "-R", "127.0.0.1:8080:[2001:db8::1]:443"),
            ("dynamic", "-D", "127.0.0.1:8080"),
        ] {
            let cmd = command(&spec(kind), None);
            let args = cmd
                .as_std()
                .get_args()
                .map(|s| s.to_str().unwrap())
                .collect::<Vec<_>>();
            assert!(args.windows(2).any(|w| w == [flag, bind]));
            for required in [
                "-N",
                "-T",
                "-oBatchMode=yes",
                "-oStrictHostKeyChecking=yes",
                "-oExitOnForwardFailure=yes",
                "-oForwardAgent=no",
                "-oPermitLocalCommand=no",
            ] {
                assert!(args.contains(&required));
            }
            assert!(args.ends_with(&["-p", "2222", "-l", "demo", "--", "host.invalid"]));
        }
    }

    #[tokio::test]
    async fn launch_and_unrecognized_diagnostics_never_count_as_ready() {
        let (tx, state) = watch::channel(Status::Starting);
        let input = b"confidential banner\nHost key verification failed.\n";
        let result = supervise(input.as_slice(), &spec("local"), &tx).await;
        assert!(result.unwrap_err().starts_with("SSH host key"));
        let wrong_port=b"debug1: remote forward success for: listen 127.0.0.1:8081, connect host.invalid:5000\n";
        assert_eq!(
            supervise(wrong_port.as_slice(), &spec("remote"), &tx).await,
            Err(EXIT)
        );
        assert!(matches!(*state.borrow(), Status::Starting));
    }
}
