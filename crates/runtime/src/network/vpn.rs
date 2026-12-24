//! Authentication and the device vault stay in the user session. Only the
//! authenticated tunnel crosses into NetworkManager or the OS helper.
mod login;
#[cfg(target_os = "linux")]
mod network_manager;
#[cfg(any(windows, target_os = "macos", test))]
mod tunnel;
#[cfg(any(windows, target_os = "macos"))]
pub(crate) use platform::service_main;
#[cfg(any(windows, target_os = "macos"))]
pub(crate) use tunnel::tunnel_helper;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as platform;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as platform;
mod vault;
use super::{NetworkKind, NetworkSpec, Outcome, Status, mpsc, oneshot, watch};
#[cfg(target_os = "linux")]
use std::path::Path;
use std::{path::PathBuf, process::Stdio, time::Duration};
#[cfg(any(test, target_os = "linux"))]
use tokio::time::sleep;
use tokio::{process::Command, time::timeout};
pub(super) use vault::{Login, check_edit, current, forget};

#[cfg(target_os = "linux")]
const NMCLI: &str = "/usr/bin/nmcli";
pub(super) const KEYRING_LABEL: &str = if cfg!(windows) {
    "Windows Credential Manager"
} else if cfg!(target_os = "macos") {
    "macOS Keychain"
} else {
    "OS keyring"
};

pub(super) fn keyring_available() -> bool {
    #[cfg(target_os = "linux")]
    return Path::new("/usr/bin/secret-tool").is_file();
    #[cfg(not(target_os = "linux"))]
    cfg!(any(windows, target_os = "macos"))
}
pub(super) fn executable() -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    return ["/usr/bin/openconnect", "/usr/sbin/openconnect"]
        .into_iter()
        .map(PathBuf::from)
        .find(|p| p.is_file());
    #[cfg(any(windows, target_os = "macos"))]
    return platform::executable();
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    None
}

// A password submitted to this connection, deliberately neither serializable nor printable.
#[derive(serde::Deserialize, zeroize::ZeroizeOnDrop)]
pub struct Password(pub String);

impl Password {
    pub(super) fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.0.is_empty() && self.0.len() <= 1024 && !self.0.contains(['\n', '\r', '\0']),
            "Enter a single-line VPN password (up to 1024 bytes)."
        );
        Ok(())
    }
}

pub(super) fn default_name(spec: &mut NetworkSpec) {
    if spec.kind == NetworkKind::Openconnect && spec.name.trim().is_empty() {
        let server = spec
            .gateway
            .strip_prefix("https://")
            .unwrap_or(&spec.gateway);
        spec.name = server
            .split('/')
            .next()
            .unwrap_or_default()
            .chars()
            .take(100)
            .collect();
    }
}
#[cfg(target_os = "linux")]
const ID: &str = "/usr/bin/id";
#[cfg(target_os = "linux")]
const UNAVAILABLE: &str = "VPN activation requires Linux NetworkManager, its OpenConnect plugin and a desktop authentication agent.";
const CLEANUP: &str =
    "VPN cleanup unconfirmed. Check the rs-termix connection in the OS network panel.";
#[cfg(any(test, target_os = "linux"))]
const AUTH: &str =
    "VPN activation failed. Check the gateway, OS sign-in and NetworkManager permissions.";

pub(super) fn capability(enabled: bool) -> (bool, &'static str) {
    if !enabled {
        return (
            false,
            "VPN activation is disabled. Use serve --enable-vpn on the runtime computer.",
        );
    }
    #[cfg(target_os = "linux")]
    return linux_capability();
    #[cfg(any(windows, target_os = "macos"))]
    if platform::installed() {
        #[cfg(windows)]
        if !platform::check_service() {
            return (
                false,
                "VPN service unavailable. Repair the rs-termix installation.",
            );
        }
        if executable().is_none() {
            return (
                false,
                "VPN files are missing or untrusted. Repair the rs-termix installation.",
            );
        }
        (
            true,
            "VPN setup complete. Connecting changes routes and DNS on this computer.",
        )
    } else if executable().is_some() {
        (
            true,
            "Approve the system VPN prompt to change routes and DNS on this computer.",
        )
    } else if cfg!(windows) {
        (
            false,
            "Run the rs-termix VPN setup installer, or install OpenConnect and its driver for portable use.",
        )
    } else {
        (
            false,
            "Install the rs-termix VPN package, or use MacPorts OpenConnect for portable use.",
        )
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    (false, "System VPN is unavailable on this platform.")
}

// Explicit, catalog-free diagnostics. Never consult a keyring or connect to a gateway.
pub(crate) async fn check_installation() -> anyhow::Result<&'static str> {
    let (available, note) = capability(true);
    anyhow::ensure!(available, "{note}");
    let mut command =
        Command::new(executable().ok_or_else(|| anyhow::anyhow!("Missing OpenConnect CLI."))?);
    command.env_clear().env("LC_ALL", "C");
    #[cfg(any(windows, target_os = "macos"))]
    platform::prepare(&mut command, false);
    let status = timeout(
        Duration::from_secs(10),
        command
            .arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .status(),
    )
    .await??;
    anyhow::ensure!(status.success(), "OpenConnect could not start.");
    #[cfg(any(windows, target_os = "macos"))]
    if platform::installed() {
        timeout(Duration::from_secs(20), tunnel::probe()).await??;
        return Ok("Bundled OpenConnect and VPN service ready.");
    }
    Ok(note)
}

#[cfg(target_os = "linux")]
fn linux_capability() -> (bool, &'static str) {
    if !Path::new(NMCLI).is_file()
        || ![
            "/usr/libexec/nm-openconnect-service",
            "/usr/lib/NetworkManager/nm-openconnect-service",
            "/usr/lib/nm-openconnect-service",
            "/usr/lib64/NetworkManager/nm-openconnect-service",
        ]
        .iter()
        .any(|path| Path::new(path).is_file())
    {
        return (false, UNAVAILABLE);
    }
    if executable().is_none() {
        return (
            true,
            "Install OpenConnect for password login, or use OS sign-in.",
        );
    }
    (
        true,
        "VPN uses NetworkManager and can change system routes and DNS on this computer.",
    )
}

#[cfg(any(test, target_os = "linux"))]
fn add_args(spec: &NetworkSpec, id: &str, user: &str) -> Vec<String> {
    let gateway = spec
        .gateway
        .strip_prefix("https://")
        .unwrap_or(&spec.gateway);
    let data = format!(
        "gateway={gateway},protocol={},cookie-flags=2,gateway-flags=2,gwcert-flags=2",
        spec.protocol
    );
    let mut args = [
        "--wait",
        "5",
        "connection",
        "add",
        "save",
        "no",
        "type",
        "vpn",
        "ifname",
        "*",
        "con-name",
        &format!("rs-termix-{id}"),
        "autoconnect",
        "no",
        "vpn-type",
        "openconnect",
        "connection.uuid",
        id,
        "connection.permissions",
        &format!("user:{user}"),
        "vpn.data",
        &data,
    ]
    .map(str::to_owned)
    .to_vec();
    if !spec.username.is_empty() {
        args.extend(["vpn.user-name".into(), spec.username.clone()]);
    }
    args
}

#[cfg(target_os = "linux")]
async fn execute(program: &str, args: Vec<String>) -> Result<String, ()> {
    let output = Command::new(program)
        .env_clear()
        .env("LC_ALL", "C")
        .env("PATH", "/usr/bin:/bin")
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|_| ())?;
    if !output.status.success() {
        return Err(());
    }
    Ok(String::from_utf8(output.stdout)
        .map_err(|_| ())?
        .trim()
        .to_owned())
}

pub(super) async fn run(
    spec: &NetworkSpec,
    status: &watch::Sender<Status>,
    cancel: oneshot::Receiver<()>,
    login: Option<Login>,
    approvals: mpsc::Receiver<(String, bool)>,
) -> Outcome {
    let (available, note) = capability(true);
    if !available {
        return Err(note);
    }
    if let Some(login) = login {
        return login::connect(login, status, cancel, approvals).await;
    }
    #[cfg(target_os = "linux")]
    return manage(spec, status, cancel, &local_user().await?, |args| {
        execute(NMCLI, args)
    })
    .await;
    #[cfg(not(target_os = "linux"))]
    {
        let _ = spec;
        Err("Use Connect to sign in to this VPN.")
    }
}

#[cfg(target_os = "linux")]
async fn local_user() -> Result<String, &'static str> {
    // Restrict the temporary profile to the OS account, independently of the
    // optional VPN user hint. Never use an HTTP-supplied connection UUID.
    timeout(Duration::from_secs(3), execute(ID, vec!["-un".into()]))
        .await
        .ok()
        .and_then(Result::ok)
        .filter(|u| {
            !u.is_empty()
                && u.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
        })
        .ok_or("Unable to determine the local desktop account.")
}

#[cfg(any(test, target_os = "linux"))]
async fn manage<F, Fut>(
    spec: &NetworkSpec,
    status: &watch::Sender<Status>,
    mut cancel: oneshot::Receiver<()>,
    user: &str,
    nmcli: F,
) -> Outcome
where
    F: Fn(Vec<String>) -> Fut,
    Fut: Future<Output = Result<String, ()>>,
{
    if cancel.try_recv().is_ok() {
        return Ok(());
    }
    let id = uuid::Uuid::new_v4().to_string();
    let short = Duration::from_secs(8);
    let remove = || {
        nmcli(
            ["--wait", "5", "connection", "delete", "uuid", &id]
                .map(str::to_owned)
                .to_vec(),
        )
    };
    // Do not interrupt add halfway through. Resolve ownership before handling
    // cancellation so an authorization dialog cannot strand a new profile.
    match timeout(short, nmcli(add_args(spec, &id, user))).await {
        Ok(Ok(_)) => {}
        Ok(Err(())) => {
            return Err(
                "NetworkManager refused the temporary VPN. Check desktop permissions and the OpenConnect plugin.",
            );
        }
        Err(_) => {
            return match timeout(short, remove()).await {
                Ok(Ok(_)) => Err("Timed out creating a VPN profile."),
                _ => Err(CLEANUP),
            };
        }
    }
    let connected = async {
        let up = ["--wait", "90", "connection", "up", "uuid", &id]
            .map(str::to_owned)
            .to_vec();
        timeout(Duration::from_secs(95), nmcli(up))
            .await
            .map_err(|_| AUTH)?
            .map_err(|_| AUTH)?;
        status.send_replace(Status::Running);
        loop {
            sleep(Duration::from_secs(4)).await;
            let check = [
                "--get-values",
                "GENERAL.STATE",
                "connection",
                "show",
                "uuid",
                &id,
            ]
            .map(str::to_owned)
            .to_vec();
            if !matches!(timeout(short,nmcli(check)).await,Ok(Ok(s)) if s=="activated") {
                return Err("VPN disconnected or unavailable. Check NetworkManager.");
            }
        }
    };
    let result = tokio::select! {
        biased;
        _ = cancel => Ok(()),
        outcome = connected => outcome,
    };
    // Deleting the owned in-memory profile also disconnects it, including
    // when the secret agent or activation is still pending.
    if !matches!(timeout(short, remove()).await, Ok(Ok(_))) {
        return Err(CLEANUP);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn spec() -> NetworkSpec {
        serde_json::from_value(serde_json::json!({
            "kind":"openconnect","name":"Office","username":"person@example.org",
            "gateway":"https://vpn.example.invalid:8443/team","protocol":"gp"
        }))
        .unwrap()
    }

    #[test]
    fn temporary_connection_is_restricted_and_non_persistent() {
        let profile = spec();
        profile.validate().unwrap();
        assert_eq!(profile.kind, NetworkKind::Openconnect);
        let args = add_args(&profile, "test-id", "test-person");
        for pair in [
            ["save", "no"],
            ["autoconnect", "no"],
            ["con-name", "rs-termix-test-id"],
            ["connection.uuid", "test-id"],
            ["connection.permissions", "user:test-person"],
            ["vpn-type", "openconnect"],
            ["vpn.user-name", "person@example.org"],
            [
                "vpn.data",
                "gateway=vpn.example.invalid:8443/team,protocol=gp,cookie-flags=2,gateway-flags=2,gwcert-flags=2",
            ],
        ] {
            assert!(args.windows(2).any(|p| p == pair));
        }
        assert!(
            !args
                .iter()
                .any(|arg| matches!(arg.as_str(), "vpn.secrets" | "--ask"))
        );
        assert!(!capability(false).0);
    }

    #[tokio::test]
    async fn stop_and_failed_authorization_only_delete_the_owned_profile() {
        for failure in [None, Some("add"), Some("up"), Some("delete")] {
            let calls = RefCell::new(Vec::<Vec<String>>::new());
            let (stop, cancel) = oneshot::channel();
            let (status, mut changes) = watch::channel(Status::Starting);
            let profile = spec();
            let worker = manage(&profile, &status, cancel, "localuser", |args| {
                let rejected = failure.is_some_and(|verb| verb == args[3]);
                calls.borrow_mut().push(args);
                std::future::ready(if rejected { Err(()) } else { Ok(String::new()) })
            });
            tokio::pin!(worker);
            if matches!(failure, None | Some("delete")) {
                tokio::select! {
                    _ = changes.changed() => assert!(matches!(*changes.borrow(),Status::Running)),
                    _ = &mut worker => panic!("stopped before activation"),
                }
                stop.send(()).unwrap();
            }
            let result = worker.await;
            let calls = calls.borrow();
            assert_eq!(calls[0][3], "add");
            assert_eq!(result.is_err(), failure.is_some());
            if failure == Some("add") {
                assert_eq!(calls.len(), 1);
                continue;
            }
            assert_eq!(calls.len(), 3);
            let id = &calls[0][calls[0]
                .iter()
                .position(|arg| arg == "connection.uuid")
                .unwrap()
                + 1];
            assert!(uuid::Uuid::parse_str(id).is_ok());
            assert_eq!(&calls[1][3..], ["up", "uuid", id]);
            assert_eq!(&calls[2][3..], ["delete", "uuid", id]);
            if failure == Some("delete") {
                assert_eq!(result, Err(CLEANUP))
            }
        }
    }

    #[tokio::test]
    async fn cancel_during_os_prompt_discards_the_temporary_connection() {
        let profile = spec();
        let (tx, _) = watch::channel(Status::Starting);
        let (stop, cancel) = oneshot::channel();
        let calls = RefCell::new(Vec::new());
        let worker = manage(&profile, &tx, cancel, "localuser", |args| {
            calls.borrow_mut().push(args[3].clone());
            async move {
                if args[3] == "up" {
                    std::future::pending::<()>().await;
                }
                Ok(String::new())
            }
        });
        tokio::pin!(worker);
        assert!(futures_util::poll!(&mut worker).is_pending());
        stop.send(()).unwrap();
        worker.await.unwrap();
        assert_eq!(*calls.borrow(), ["add", "up", "delete"]);
    }
}
