//! One client at a time, and a record of it that survives a killed broker.
use super::*;
use std::{
    fs::File,
    io::{Read, Seek, Write},
    os::unix::fs::OpenOptionsExt,
};

const RECORD: &str = "/private/var/run/io.github.rs-termix.vpn.pid";
const END: Duration = Duration::from_secs(10);
/// For another broker or helper that is still ending its client.
const BETWEEN: Duration = Duration::from_secs(10);

/// Process ID and start time, because an ID alone can belong to a newer process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Process {
    pid: libc::pid_t,
    seconds: u64,
    micros: u64,
}
impl Process {
    fn of(pid: libc::pid_t) -> Option<Self> {
        // SAFETY: a structure of plain numbers, for which zero is valid.
        let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of_val(&info) as libc::c_int;
        // SAFETY: the buffer is writable for the size that is given.
        let read = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDTBSDINFO,
                0,
                (&mut info as *mut libc::proc_bsdinfo).cast(),
                size,
            )
        };
        (read == size).then_some(Self {
            pid,
            seconds: info.pbi_start_tvsec,
            micros: info.pbi_start_tvusec,
        })
    }
    fn parse(text: &str) -> Option<Self> {
        let mut parts = text.trim_end().split(' ');
        let process = Self {
            pid: parts.next()?.parse().ok()?,
            seconds: parts.next()?.parse().ok()?,
            micros: parts.next()?.parse().ok()?,
        };
        (process.pid > 1 && parts.next().is_none()).then_some(process)
    }
    fn alive(self) -> bool {
        Self::of(self.pid) == Some(self)
    }
    async fn ended(self, limit: Duration) -> bool {
        timeout(limit, async {
            while self.alive() {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .is_ok()
    }
    /// SIGTERM first, so that its script restores routes and DNS.
    async fn end(self) {
        for signal in [libc::SIGTERM, libc::SIGKILL] {
            if self.alive() {
                // SAFETY: a recorded client of ours that was just checked. No process group.
                unsafe {
                    libc::kill(self.pid, signal);
                }
            }
            if self.ended(END).await {
                return;
            }
        }
    }
}

/// Locked while this broker lives. The system releases the lock if it is killed, and the
/// content then names the client that is left.
pub(in super::super) struct Lease(File);
impl Lease {
    pub(in super::super) async fn take() -> anyhow::Result<Self> {
        Self::at(Path::new(RECORD), 0, BETWEEN).await
    }
    async fn at(path: &Path, owner: libc::uid_t, wait: Duration) -> anyhow::Result<Self> {
        let mut file = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)?;
        let metadata = file.metadata()?;
        ensure!(
            metadata.is_file() && metadata.uid() == owner && metadata.mode() & 0o077 == 0,
            "VPN record is not private"
        );
        let locked = timeout(wait, async {
            while file.try_lock().is_err() {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        });
        ensure!(locked.await.is_ok(), "Another VPN is active");
        let mut text = String::new();
        (&mut file).take(128).read_to_string(&mut text)?;
        if let Some(left) = Process::parse(&text) {
            left.end().await;
        }
        let mut lease = Self(file);
        lease.write("")?;
        Ok(lease)
    }
    fn write(&mut self, text: &str) -> std::io::Result<()> {
        self.0.set_len(0)?;
        self.0.rewind()?;
        self.0.write_all(text.as_bytes())?;
        self.0.sync_all()
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        let _ = self.write("");
    }
}
impl Host for Lease {
    fn started(&mut self, child: &Child) -> anyhow::Result<()> {
        let pid = child.id().and_then(|id| libc::pid_t::try_from(id).ok());
        let process = pid
            .and_then(Process::of)
            .context("Cannot identify VPN client")?;
        let text = format!("{} {} {}\n", process.pid, process.seconds, process.micros);
        self.write(&text)?;
        Ok(())
    }
    fn local(&self, ip: IpAddr) -> bool {
        // An assigned unicast address can be bound locally. No packet is sent.
        std::net::UdpSocket::bind((ip, 0)).is_ok()
    }
    async fn stop(&self, child: &mut Child, keep_session: bool) -> bool {
        stop(child, keep_session).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn uid() -> libc::uid_t {
        // SAFETY: takes no arguments.
        unsafe { libc::geteuid() }
    }
    fn sleeper() -> Child {
        Command::new("/bin/sleep")
            .arg("30")
            .kill_on_drop(true)
            .spawn()
            .unwrap()
    }

    #[tokio::test]
    async fn a_client_of_a_killed_broker_is_ended_and_no_other_process() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("record");
        let (mut left, mut other) = (sleeper(), sleeper());
        let mut lease = Lease::at(&path, uid(), Duration::ZERO).await.unwrap();
        lease.started(&left).unwrap();
        assert!(Lease::at(&path, uid(), Duration::ZERO).await.is_err());
        // What a killed broker leaves: the content without the lock.
        let text = std::fs::read_to_string(&path).unwrap();
        drop(lease);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "");
        std::fs::write(&path, text).unwrap();
        // The parent has to collect it, or it stays visible as a zombie.
        let (lease, status) = tokio::join!(Lease::at(&path, uid(), Duration::ZERO), left.wait());
        assert!(!status.unwrap().success());
        drop(lease.unwrap());

        // The same ID with another start time is another process.
        let mut process = Process::of(other.id().unwrap() as libc::pid_t).unwrap();
        process.micros ^= 1;
        std::fs::write(
            &path,
            format!("{} {} {}\n", process.pid, process.seconds, process.micros),
        )
        .unwrap();
        drop(Lease::at(&path, uid(), Duration::ZERO).await.unwrap());
        assert!(other.try_wait().unwrap().is_none());
        other.kill().await.unwrap();
    }

    #[tokio::test]
    async fn the_next_client_waits_for_a_lease_that_ends() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("record");
        let first = Lease::at(&path, uid(), Duration::ZERO).await.unwrap();
        let end = async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            drop(first);
        };
        let (next, ()) = tokio::join!(Lease::at(&path, uid(), Duration::from_secs(5)), end);
        assert!(next.is_ok());
    }

    #[tokio::test]
    async fn a_link_or_shared_record_is_refused() {
        let folder = tempfile::tempdir().unwrap();
        let (path, link) = (folder.path().join("record"), folder.path().join("link"));
        std::fs::write(&path, "").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(Lease::at(&path, uid(), Duration::ZERO).await.is_err());
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(Lease::at(&link, uid(), Duration::ZERO).await.is_err());
        for text in ["", "1 2 3", "x", "12 3", "12 3 4 5", "-5 1 1"] {
            assert!(Process::parse(text).is_none(), "{text}");
        }
    }
}
