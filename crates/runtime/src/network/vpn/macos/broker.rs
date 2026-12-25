//! The package, executable and every ancestor must be protected by root.
use super::*;
use std::os::fd::FromRawFd;

const APP: &str = "/Library/rs-termix/rs-termix.app/Contents/MacOS/rs-termix";
pub(super) const OPENCONNECT: &str =
    "/Library/rs-termix/rs-termix.app/Contents/Resources/vpn/openconnect";
pub(super) const SCRIPT: &str =
    "/Library/rs-termix/rs-termix.app/Contents/Resources/vpn/vpnc-script";
pub(super) const OPENVPN: &str = "/Library/rs-termix/rs-termix.app/Contents/Resources/vpn/openvpn";
pub(super) const DNS_UPDOWN: &str =
    "/Library/rs-termix/rs-termix.app/Contents/Resources/vpn/dns-updown";
pub(super) const OPENSSL_CONF: &str =
    "/Library/rs-termix/rs-termix.app/Contents/Resources/vpn/openssl.cnf";
const SOCKET: &str = "/private/var/run/io.github.rs-termix.vpn.sock";

pub(in super::super) fn installed() -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.canonicalize().ok())
        .is_some_and(|p| p == Path::new(APP))
}

pub(super) async fn channel() -> anyhow::Result<UnixStream> {
    ensure!(installed(), "VPN package installation is not protected");
    ensure!(trusted(Path::new(APP)), "VPN application is not protected");
    validate_socket(Path::new(SOCKET))?;
    let stream = timeout(Duration::from_secs(10), UnixStream::connect(SOCKET)).await??;
    ensure!(
        stream.peer_cred()?.uid() == 0,
        "VPN service is not privileged"
    );
    // The listening socket belongs to launchd, so LOCAL_PEERPID may report
    // PID 1 rather than the daemon that accepts the connected descriptor.
    ensure!(
        peer_pid(&stream)? == 1 || same_executable(&stream).is_ok(),
        "Unexpected VPN socket peer"
    );
    Ok(stream)
}

unsafe extern "C" {
    fn launch_activate_socket(
        name: *const libc::c_char,
        fds: *mut *mut libc::c_int,
        count: *mut libc::size_t,
    ) -> libc::c_int;
}

pub(crate) async fn service_main() -> anyhow::Result<()> {
    // SAFETY: geteuid takes no arguments.
    ensure!(
        unsafe { libc::geteuid() } == 0
            && installed()
            && [APP, OPENCONNECT, SCRIPT]
                .iter()
                .all(|p| trusted(Path::new(p))),
        "VPN service requires the protected package"
    );
    let mut fds = std::ptr::null_mut();
    let mut count = 0;
    // SAFETY: launchd allocates an array of count descriptors; outputs are valid pointers.
    let result = unsafe { launch_activate_socket(c"VPN".as_ptr(), &mut fds, &mut count) };
    ensure!(
        result == 0 && count == 1 && !fds.is_null(),
        "VPN launchd socket unavailable"
    );
    // SAFETY: successful activation transfers the descriptor to this process.
    let fd = unsafe { *fds };
    // SAFETY: launch_activate_socket allocates the array with malloc.
    unsafe { libc::free(fds.cast()) };
    // SAFETY: fd is the uniquely owned listening descriptor from launchd.
    let listener = unsafe { std::os::unix::net::UnixListener::from_raw_fd(fd) };
    listener.set_nonblocking(true)?;
    let listener = UnixListener::from_std(listener)?;
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    loop {
        let accepted = tokio::select! {
            _ = terminate.recv() => return Ok(()),
            result = timeout(Duration::from_secs(30), listener.accept()) => result,
        };
        let Ok(accepted) = accepted else {
            return Ok(());
        };
        let (mut stream, _) = accepted?;
        // /dev/console ownership follows the active local GUI session. Reject
        // root/loginwindow and background users, including fast-user switching.
        let console = std::fs::metadata("/dev/console")?.uid();
        if console == 0 || stream.peer_cred()?.uid() != console || same_executable(&stream).is_err()
        {
            // Drain the fixed request header so the probe receives an explicit
            // denial rather than an ECONNRESET caused by unread probe bytes.
            let mut header = [0u8; 4];
            let _ = timeout(
                Duration::from_secs(2),
                tokio::io::AsyncReadExt::read_exact(&mut stream, &mut header),
            )
            .await;
            let _ = tokio::io::AsyncWriteExt::write_u8(&mut stream, 6).await;
            let _ = tokio::io::AsyncWriteExt::shutdown(&mut stream).await;
            continue;
        }
        // Only one tunnel at a time. The generic supervisor handles IPC EOF,
        // graceful SIGINT and bounded forced termination before we accept again.
        let mut stopping = false;
        let shutdown = async {
            terminate.recv().await;
            stopping = true;
        };
        let _ = super::super::tunnel::serve_channel(stream, shutdown).await;
        if stopping {
            return Ok(());
        }
    }
}

fn validate_socket(path: &Path) -> anyhow::Result<()> {
    ensure!(path == Path::new(SOCKET), "Unexpected VPN socket path");
    for ancestor in path.parent().context("Missing socket parent")?.ancestors() {
        let metadata = std::fs::symlink_metadata(ancestor)?;
        ensure!(
            metadata.is_dir() && metadata.uid() == 0 && metadata.mode() & 0o022 == 0,
            "VPN socket parent is not protected"
        );
    }
    let metadata = std::fs::symlink_metadata(path)?;
    ensure!(
        metadata.file_type().is_socket() && metadata.uid() == 0,
        "VPN socket is not root-owned"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_arbitrary_socket_paths() {
        assert!(validate_socket(Path::new("/tmp/test.sock")).is_err());
    }
}
