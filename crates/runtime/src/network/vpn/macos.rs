//! Installed socket-activated broker, with portable per-connection elevation.
#[path = "macos/broker.rs"]
mod broker;
#[path = "macos/lease.rs"]
mod lease;
use super::{BoxFuture, VpnError, tunnel::Host};
use anyhow::{Context, ensure};
pub(super) use broker::installed;
pub(crate) use broker::service_main;
pub(super) use lease::Lease;
use std::{
    net::IpAddr,
    os::{
        fd::AsRawFd,
        unix::{
            ffi::OsStrExt,
            fs::{FileTypeExt, MetadataExt, PermissionsExt},
        },
    },
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    net::{UnixListener, UnixStream},
    process::{Child, Command},
    time::timeout,
};

const SCRIPT: &str = "/opt/local/etc/vpnc-scripts/vpnc-script";
const OPENCONNECT: &str = "/opt/local/sbin/openconnect";
// Apple documents quoted form for shell arguments and administrator privileges:
// https://developer.apple.com/library/archive/documentation/LanguagesUtilities/Conceptual/MacAutomationScriptingGuide/CallCommandLineUtilities.html
// Only the executable and private socket path enter this fixed script.
const ELEVATE: &str = r#"on run argv
with timeout of 86400 seconds
 do shell script (quoted form of (item 1 of argv)) & " --vpn-tunnel-helper " & (quoted form of (item 2 of argv)) with administrator privileges
end timeout
end run"#;

/// MacPorts uses a root-owned prefix on both Intel and Apple Silicon.
/// Homebrew's normally user-owned prefix is unsuitable for privileged scripts.
pub(super) fn executable() -> Option<PathBuf> {
    ([openconnect(), script()]
        .iter()
        .all(|p| trusted(Path::new(p)))
        && settings().is_some())
    .then(|| PathBuf::from(openconnect()))
}
/// The bundled OpenVPN, and the program that it runs to change DNS. Only the installed
/// application has them.
#[allow(dead_code)] // For `openvpn::helper`, which does not start it yet.
pub(super) fn openvpn() -> Option<(PathBuf, PathBuf)> {
    let files = [broker::OPENVPN, broker::DNS_UPDOWN].map(Path::new);
    (installed() && settings().is_some() && files.iter().all(|p| trusted(p)))
        .then(|| (files[0].into(), files[1].into()))
}
/// An empty file, so that a client's libraries read no settings from a folder that others
/// can write. None: the installation is damaged.
fn settings() -> Option<&'static str> {
    if !installed() {
        return Some("/dev/null");
    }
    let path = Path::new(broker::OPENSSL_CONF);
    (protected(path) && std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() == 0))
        .then_some(broker::OPENSSL_CONF)
}
/// Whether this portable copy may ask for administrator rights.
pub(super) fn protected_copy() -> bool {
    std::env::current_exe().is_ok_and(|exe| trusted(&exe))
}
/// launchd starts the next broker by itself, so there is nothing to wait for.
pub(super) fn ended() -> BoxFuture<'static, Result<(), VpnError>> {
    Box::pin(async { Ok(()) })
}

fn trusted(path: &Path) -> bool {
    protected(path) && std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.mode() & 0o111 != 0)
}
/// Whether only root can change or replace what is at this path.
fn protected(path: &Path) -> bool {
    // Check both the symlink namespace and final target so neither can be swapped
    // by an unprivileged account after capability discovery.
    let Ok(resolved) = path.canonicalize() else {
        return false;
    };
    [path, resolved.as_path()].into_iter().all(|p| {
        p.ancestors().all(|ancestor| {
            std::fs::metadata(ancestor).is_ok_and(|m| m.uid() == 0 && m.mode() & 0o022 == 0)
        })
    })
}

fn openconnect() -> &'static str {
    if installed() {
        broker::OPENCONNECT
    } else {
        OPENCONNECT
    }
}
fn script() -> &'static str {
    if installed() { broker::SCRIPT } else { SCRIPT }
}

pub(super) fn prepare(command: &mut Command, tunnel: bool) {
    command.current_dir("/").env(
        "PATH",
        if installed() {
            "/usr/bin:/bin:/usr/sbin:/sbin"
        } else {
            "/usr/bin:/bin:/usr/sbin:/sbin:/opt/local/bin:/opt/local/sbin"
        },
    );
    // GnuTLS has a settings file too.
    let settings = settings().unwrap_or("/dev/null");
    command
        .env("OPENSSL_CONF", settings)
        .env("GNUTLS_SYSTEM_PRIORITY_FILE", settings);
    if tunnel {
        command.arg("--script").arg(script());
    }
}

pub(super) async fn channel() -> anyhow::Result<UnixStream> {
    if installed() {
        return broker::channel().await;
    }
    ensure!(protected_copy(), "This copy of rs-termix is not protected");
    let directory = tempfile::Builder::new()
        .prefix("rs-termix-vpn-")
        .rand_bytes(16)
        .tempdir_in("/private/tmp")?;
    std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))?;
    let socket = directory.path().join("channel.sock");
    let listener = UnixListener::bind(&socket)?;
    std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))?;
    let mut elevation = Command::new("/usr/bin/osascript");
    elevation
        .env_clear()
        .env("LC_ALL", "C")
        .current_dir("/")
        .arg("-e")
        .arg(ELEVATE)
        .arg(std::env::current_exe()?)
        .arg(&socket)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let mut child = elevation
        .spawn()
        .context("Unable to request macOS administrator authorization")?;
    let stream = timeout(Duration::from_secs(120), async {
        tokio::select! {
            result = listener.accept() => {
                let (stream, _) = result?;
                ensure!(stream.peer_cred()?.uid() == 0, "VPN helper is not privileged");
                same_executable(&stream)?;
                Ok::<_, anyhow::Error>(stream)
            }
            _ = child.wait() => anyhow::bail!("macOS VPN authorization was refused or cancelled"),
        }
    })
    .await
    .context("macOS VPN authorization timed out")??;
    // The helper lifetime follows IPC EOF. Reap the authorization process when it
    // finishes, without keeping the socket or private directory alive.
    tokio::spawn(async move {
        let _ = child.wait().await;
    });
    Ok(stream)
}

pub(super) async fn accept(id: &str) -> anyhow::Result<UnixStream> {
    // SAFETY: geteuid has no pointer arguments.
    ensure!(
        unsafe { libc::geteuid() } == 0,
        "VPN tunnel helper requires administrator authorization"
    );
    let socket = Path::new(id);
    let parent = socket.parent().context("Invalid VPN socket")?;
    ensure!(
        socket.file_name().is_some_and(|n| n == "channel.sock")
            && parent.parent() == Some(Path::new("/private/tmp")),
        "Invalid VPN socket location"
    );
    let name = parent
        .file_name()
        .and_then(|n| n.to_str())
        .context("Invalid VPN socket directory")?;
    ensure!(
        name.strip_prefix("rs-termix-vpn-")
            .is_some_and(|s| s.len() == 16 && s.bytes().all(|b| b.is_ascii_alphanumeric())),
        "Invalid VPN socket directory"
    );
    let directory = std::fs::symlink_metadata(parent)?;
    let metadata = std::fs::symlink_metadata(socket)?;
    ensure!(
        directory.is_dir()
            && directory.mode() & 0o777 == 0o700
            && metadata.file_type().is_socket()
            && metadata.mode() & 0o777 == 0o600
            && metadata.uid() == directory.uid(),
        "VPN socket is not private"
    );
    let stream = timeout(Duration::from_secs(5), UnixStream::connect(socket)).await??;
    ensure!(
        stream.peer_cred()?.uid() == directory.uid(),
        "VPN socket owner mismatch"
    );
    same_executable(&stream)?;
    Ok(stream)
}

fn peer_pid(stream: &UnixStream) -> anyhow::Result<libc::pid_t> {
    let mut pid: libc::pid_t = 0;
    let mut length = std::mem::size_of_val(&pid) as libc::socklen_t;
    // Darwin LOCAL_PEERPID authenticates the process at connect/listen time.
    // https://github.com/apple-oss-distributions/xnu/blob/main/bsd/sys/un.h
    // SAFETY: pointers reference initialized writable buffers of the supplied sizes.
    let result = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_LOCAL,
            libc::LOCAL_PEERPID,
            (&mut pid as *mut libc::pid_t).cast(),
            &mut length,
        )
    };
    ensure!(
        result == 0 && length as usize == std::mem::size_of_val(&pid) && pid > 0,
        "Cannot identify VPN peer"
    );
    Ok(pid)
}

fn same_executable(stream: &UnixStream) -> anyhow::Result<()> {
    let pid = peer_pid(stream)?;
    let mut buffer = [0u8; 4096];
    // SAFETY: buffer is writable for its declared length.
    let size = unsafe { libc::proc_pidpath(pid, buffer.as_mut_ptr().cast(), buffer.len() as u32) };
    ensure!(size > 0, "Cannot identify VPN peer executable");
    let end = buffer
        .iter()
        .position(|b| *b == 0)
        .context("Invalid VPN peer executable")?;
    let peer = std::fs::metadata(Path::new(std::ffi::OsStr::from_bytes(&buffer[..end])))?;
    let own = std::fs::metadata(std::env::current_exe()?)?;
    ensure!(
        peer.dev() == own.dev() && peer.ino() == own.ino(),
        "VPN peer is not this rs-termix executable"
    );
    Ok(())
}

/// After SIGHUP the client keeps its session on the server, after SIGINT it logs off.
async fn stop(child: &mut Child, keep_session: bool) -> bool {
    if let Ok(Some(_)) = child.try_wait() {
        return true;
    }
    if let Some(id) = child.id().and_then(|id| i32::try_from(id).ok()) {
        // SAFETY: the unreaped child exclusively owns this PID; no process group.
        unsafe {
            libc::kill(
                id,
                if keep_session {
                    libc::SIGHUP
                } else {
                    libc::SIGINT
                },
            );
        }
        if matches!(
            timeout(Duration::from_secs(8), child.wait()).await,
            Ok(Ok(_))
        ) {
            return true;
        }
    }
    let _ = child.start_kill();
    let _ = timeout(Duration::from_secs(3), child.wait()).await;
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn elevation_only_interpolates_quoted_local_arguments() {
        assert_eq!(ELEVATE.matches("quoted form of (item").count(), 2);
        assert!(!ELEVATE.contains("password"));
        assert!(ELEVATE.contains("with administrator privileges"));
    }
    #[test]
    fn user_owned_executable_is_not_privileged_installation() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("openconnect");
        std::fs::write(&path, "synthetic").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert!(!trusted(&path));
    }
    #[tokio::test]
    async fn kernel_peer_matches_current_executable() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("peer");
        let listener = UnixListener::bind(&path).unwrap();
        let left = UnixStream::connect(&path).await.unwrap();
        let (right, _) = listener.accept().await.unwrap();
        same_executable(&left).unwrap();
        same_executable(&right).unwrap();
    }
    #[test]
    fn tunnel_uses_only_fixed_script_and_working_directory() {
        let mut command = Command::new(OPENCONNECT);
        prepare(&mut command, true);
        let command = command.as_std();
        assert_eq!(command.get_current_dir(), Some(Path::new("/")));
        assert_eq!(command.get_args().collect::<Vec<_>>(), ["--script", SCRIPT]);
    }
    #[tokio::test]
    async fn stop_waits_for_owned_child_and_leaves_other_child_alive() {
        let mut owned = Command::new("/bin/sleep")
            .arg("30")
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut unrelated = Command::new("/bin/sleep")
            .arg("30")
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        assert!(stop(&mut owned, false).await);
        assert!(owned.try_wait().unwrap().is_some());
        assert!(unrelated.try_wait().unwrap().is_none());
        unrelated.kill().await.unwrap();
    }
    #[tokio::test]
    async fn helper_rejects_arbitrary_destination() {
        assert!(accept("/tmp/arbitrary.sock").await.is_err());
    }
}
