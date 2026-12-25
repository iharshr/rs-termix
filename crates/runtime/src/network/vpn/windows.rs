//! Authenticated one-session SCM broker, with a one-shot UAC portable fallback.
#[path = "windows/protect.rs"]
mod protect;
#[path = "windows/service.rs"]
mod service;
use super::{BoxFuture, VpnError, tunnel::Host};
use anyhow::{Context, ensure};
pub(crate) use service::{check_service, service_main};
pub(super) use service::{ended, installed};
use std::{
    ffi::OsStr,
    net::IpAddr,
    os::windows::{ffi::OsStrExt, io::AsRawHandle},
    path::PathBuf,
    time::Duration,
};
use tokio::{
    net::windows::named_pipe::{ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions},
    process::{Child, Command},
    time::{sleep, timeout},
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, ERROR_CANCELLED, GetLastError, HANDLE, LocalFree},
    Security::{
        Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1},
        EqualSid, GetTokenInformation, SECURITY_ATTRIBUTES, TOKEN_ELEVATION, TOKEN_QUERY,
        TOKEN_USER, TokenElevation, TokenUser,
    },
    System::{
        Console::{
            AllocConsole, CTRL_C_EVENT, FreeConsole, GenerateConsoleCtrlEvent, GetConsoleWindow,
        },
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        },
        Pipes::{GetNamedPipeClientProcessId, GetNamedPipeServerProcessId},
        SystemInformation::GetSystemDirectoryW,
        Threading::{
            CREATE_NO_WINDOW, GetCurrentProcess, GetProcessId, OpenProcess, OpenProcessToken,
            PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
        },
    },
    UI::{
        Shell::{
            CSIDL_PROGRAM_FILES, CSIDL_PROGRAM_FILESX86, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS,
            SHELLEXECUTEINFOW, SHGetFolderPathW, ShellExecuteExW,
        },
        WindowsAndMessaging::{GetSystemMetrics, SM_REMOTESESSION, SW_HIDE, ShowWindow},
    },
};
fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(Some(0)).collect()
}
struct Handle(HANDLE);
unsafe impl Send for Handle {}
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}
fn program_files(id: u32) -> Option<PathBuf> {
    let mut buf = [0u16; 260];
    (unsafe {
        SHGetFolderPathW(
            std::ptr::null_mut(),
            id as i32,
            std::ptr::null_mut(),
            0,
            buf.as_mut_ptr(),
        )
    } == 0)
        .then(|| {
            PathBuf::from(String::from_utf16_lossy(
                &buf[..buf.iter().position(|c| *c == 0).unwrap_or(buf.len())],
            ))
        })
}
pub(super) fn executable() -> Option<PathBuf> {
    if installed() {
        let exe = std::env::current_exe()
            .ok()?
            .parent()?
            .join("vpn/openconnect.exe");
        return (exe.is_file()
            && exe.parent()?.join("vpnc-script-win.js").is_file()
            && settings().is_some())
        .then_some(exe);
    }
    [CSIDL_PROGRAM_FILES, CSIDL_PROGRAM_FILESX86]
        .into_iter()
        .filter_map(program_files)
        .flat_map(|p| {
            [
                p.join("rs-termix").join("vpn"),
                p.join("OpenConnect"),
                p.join("OpenConnect-GUI"),
            ]
        })
        .find_map(|dir| {
            let exe = dir.join("openconnect.exe");
            // Packaged OpenConnect expects its routing script alongside the CLI.
            (exe.is_file() && dir.join("vpnc-script-win.js").is_file()).then_some(exe)
        })
}
/// The empty file that the installer puts beside the clients, so that OpenSSL reads no
/// settings from a folder that others can write.
fn settings() -> Option<PathBuf> {
    let file = std::env::current_exe()
        .ok()?
        .parent()?
        .join("vpn/openssl.cnf");
    std::fs::symlink_metadata(&file)
        .is_ok_and(|m| m.is_file() && m.len() == 0)
        .then_some(file)
}
/// The bundled OpenVPN. Only the installed application has one.
#[allow(dead_code)] // For `openvpn::helper`, which does not start it yet.
pub(super) fn openvpn() -> Option<PathBuf> {
    let exe = std::env::current_exe()
        .ok()?
        .parent()?
        .join("vpn/openvpn/openvpn.exe");
    (installed() && settings().is_some() && exe.is_file()).then_some(exe)
}
/// Whether this portable copy may ask for elevation.
pub(super) fn protected_copy() -> bool {
    std::env::current_exe().is_ok_and(|exe| protect::trusted(&exe))
}
/// For the review: a VPN can cut the connection it is controlled through.
pub(super) fn remote_desktop() -> Option<&'static str> {
    // SAFETY: takes a number and returns one.
    (unsafe { GetSystemMetrics(SM_REMOTESESSION) } != 0)
        .then_some("You are connected through Remote Desktop. This VPN can end that session.")
}
pub(super) fn prepare(command: &mut Command, tunnel: bool) {
    let mut buf = [0u16; 32768];
    let len = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if len > 0 && len < buf.len() {
        let system = PathBuf::from(String::from_utf16_lossy(&buf[..len]));
        command.env("PATH", &system);
        if let Some(root) = system.parent() {
            command.env("SystemRoot", root).env("WINDIR", root);
        }
        command.current_dir(system);
    }
    if let Some(dir) = command
        .as_std()
        .get_program()
        .to_str()
        .and_then(|p| std::path::Path::new(p).parent())
    {
        let dir = dir.to_owned();
        command.current_dir(dir);
    }
    // `NUL` reads as an empty file, for a portable copy.
    command.env(
        "OPENSSL_CONF",
        settings()
            .filter(|_| installed())
            .unwrap_or_else(|| "NUL".into()),
    );
    command.creation_flags(if tunnel { 0 } else { CREATE_NO_WINDOW });
}
fn token(process: HANDLE) -> anyhow::Result<Handle> {
    let mut h = std::ptr::null_mut();
    ensure!(
        unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut h) } != 0,
        "Cannot inspect VPN peer token."
    );
    Ok(Handle(h))
}
fn user(token: HANDLE) -> anyhow::Result<Vec<usize>> {
    let mut len = 0;
    unsafe {
        GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut len);
    }
    let mut bytes = vec![0usize; (len as usize).div_ceil(std::mem::size_of::<usize>())];
    ensure!(
        unsafe { GetTokenInformation(token, TokenUser, bytes.as_mut_ptr().cast(), len, &mut len) }
            != 0,
        "Cannot inspect VPN peer user."
    );
    Ok(bytes)
}
fn verify_peer(pid: u32) -> anyhow::Result<()> {
    let h = Handle(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) });
    ensure!(!h.0.is_null(), "Cannot inspect VPN peer.");
    let mut image = vec![0u16; 32768];
    let mut len = image.len() as u32;
    ensure!(
        unsafe { QueryFullProcessImageNameW(h.0, 0, image.as_mut_ptr(), &mut len) } != 0,
        "Cannot inspect VPN peer image."
    );
    let peer = PathBuf::from(String::from_utf16_lossy(&image[..len as usize])).canonicalize()?;
    ensure!(
        peer == std::env::current_exe()?.canonicalize()?,
        "VPN peer image mismatch."
    );
    let a = user(token(h.0)?.0)?;
    let b = user(token(unsafe { GetCurrentProcess() })?.0)?;
    let a = unsafe { &*(a.as_ptr().cast::<TOKEN_USER>()) };
    let b = unsafe { &*(b.as_ptr().cast::<TOKEN_USER>()) };
    ensure!(
        unsafe { EqualSid(a.User.Sid, b.User.Sid) } != 0,
        "VPN peer user mismatch."
    );
    Ok(())
}
fn pipe_name(id: &str) -> anyhow::Result<String> {
    let parsed = uuid::Uuid::parse_str(id).context("Invalid VPN helper identifier.")?;
    ensure!(
        parsed.get_version_num() == 4 && parsed.to_string() == id,
        "Invalid VPN helper identifier."
    );
    Ok(format!(r"\\.\pipe\rs-termix-vpn-{id}"))
}
fn private_pipe(id: &str) -> anyhow::Result<NamedPipeServer> {
    let name = pipe_name(id)?;
    // Protected DACL: owner, administrators and SYSTEM only; reject network clients too.
    let sddl = wide("D:P(D;;GA;;;NU)(A;;GA;;;OW)(A;;GA;;;BA)(A;;GA;;;SY)");
    let mut sd = std::ptr::null_mut();
    ensure!(
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                std::ptr::null_mut(),
            )
        } != 0,
        "Cannot secure VPN pipe."
    );
    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd,
        bInheritHandle: 0,
    };
    let server = unsafe {
        ServerOptions::new()
            .first_pipe_instance(true)
            .reject_remote_clients(true)
            .create_with_security_attributes_raw(
                name,
                (&sa as *const SECURITY_ATTRIBUTES).cast_mut().cast(),
            )
    };
    unsafe {
        LocalFree(sd);
    }
    server.context("Cannot create private VPN pipe.")
}
pub(super) async fn channel() -> anyhow::Result<NamedPipeServer> {
    let id = uuid::Uuid::new_v4().to_string();
    let server = private_pipe(&id)?;
    if installed() {
        service::connect(&server, &id).await?;
        return Ok(server);
    }
    ensure!(protected_copy(), "This copy of rs-termix is not protected.");
    // ShellExecute may block during UAC. Never block the async runtime worker.
    let process = tokio::task::spawn_blocking(move || -> anyhow::Result<Handle> {
        let exe = wide(std::env::current_exe()?);
        let verb = wide("runas");
        let args = wide(format!("--vpn-tunnel-helper {id}"));
        let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
        info.cbSize = std::mem::size_of_val(&info) as u32;
        info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
        info.lpVerb = verb.as_ptr();
        info.lpFile = exe.as_ptr();
        info.lpParameters = args.as_ptr();
        info.nShow = SW_HIDE;
        if unsafe { ShellExecuteExW(&mut info) } == 0 {
            // SAFETY: no arguments, directly after the call that failed.
            return Err(if unsafe { GetLastError() } == ERROR_CANCELLED {
                VpnError::Cancelled.into()
            } else {
                VpnError::Permission.into()
            });
        }
        ensure!(!info.hProcess.is_null(), "VPN elevation failed.");
        Ok(Handle(info.hProcess))
    })
    .await??;
    timeout(Duration::from_secs(30), server.connect())
        .await
        .context("VPN helper timed out.")??;
    let mut pid = 0;
    ensure!(
        unsafe { GetNamedPipeClientProcessId(server.as_raw_handle().cast(), &mut pid) } != 0
            && pid == unsafe { GetProcessId(process.0) },
        "VPN helper identity mismatch."
    );
    verify_peer(pid)?;
    Ok(server)
}
pub(super) async fn accept(id: &str) -> anyhow::Result<NamedPipeClient> {
    let name = pipe_name(id)?;
    let t = token(unsafe { GetCurrentProcess() })?;
    let mut elevation: TOKEN_ELEVATION = unsafe { std::mem::zeroed() };
    let mut len = 0;
    ensure!(
        unsafe {
            GetTokenInformation(
                t.0,
                TokenElevation,
                (&mut elevation as *mut TOKEN_ELEVATION).cast(),
                std::mem::size_of_val(&elevation) as u32,
                &mut len,
            )
        } != 0
            && elevation.TokenIsElevated != 0,
        "VPN helper requires elevation."
    );
    // Tokio ClientOptions defaults to SECURITY_IDENTIFICATION, preventing a
    // pipe server from impersonating this elevated client. Keep that default.
    let client = timeout(Duration::from_secs(10), async {
        loop {
            match ClientOptions::new().open(&name) {
                Ok(c) => return Ok(c),
                Err(e) if e.raw_os_error() == Some(231) => sleep(Duration::from_millis(50)).await,
                Err(e) => return Err(e),
            }
        }
    })
    .await
    .context("VPN pipe timed out.")??;
    let mut pid = 0;
    ensure!(
        unsafe { GetNamedPipeServerProcessId(client.as_raw_handle().cast(), &mut pid) } != 0,
        "Cannot inspect VPN pipe owner."
    );
    verify_peer(pid)?;
    Ok(client)
}
static PRIVATE_CONSOLE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
unsafe extern "system" fn console_handler(event: u32) -> i32 {
    i32::from(event == CTRL_C_EVENT)
}
fn initialize_helper() -> anyhow::Result<()> {
    // Dedicated one-shot process only. Detach inherited console before allocating
    // our own so that stopping the tunnel can never signal the desktop terminal.
    unsafe {
        FreeConsole();
    }
    ensure!(
        unsafe { AllocConsole() } != 0,
        "Cannot allocate isolated VPN console."
    );
    unsafe {
        ShowWindow(GetConsoleWindow(), SW_HIDE);
    }
    ensure!(
        unsafe {
            windows_sys::Win32::System::Console::SetConsoleCtrlHandler(Some(console_handler), 1)
        } != 0,
        "Cannot protect VPN helper console."
    );
    PRIVATE_CONSOLE.store(true, std::sync::atomic::Ordering::Release);
    Ok(())
}
/// Everything the client starts ends with the broker, however the broker ends.
pub(super) struct Lease(Handle);
impl Lease {
    pub(super) async fn take() -> anyhow::Result<Self> {
        initialize_helper()?;
        // SAFETY: a new job without a name or special security.
        let job = Handle(unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) });
        ensure!(!job.0.is_null(), "Cannot create VPN job.");
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: the structure belongs to this class and has the size that is given.
        let set = unsafe {
            SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of_val(&limits) as u32,
            )
        };
        ensure!(set != 0, "Cannot limit VPN job.");
        Ok(Self(job))
    }
}
impl Host for Lease {
    fn started(&mut self, child: &Child) -> anyhow::Result<()> {
        let process = child.raw_handle().context("VPN client ended")?;
        // SAFETY: both handles are open.
        let assigned = unsafe { AssignProcessToJobObject(self.0.0, process.cast()) };
        ensure!(assigned != 0, "Cannot assign VPN client to its job.");
        Ok(())
    }
    fn local(&self, ip: IpAddr) -> bool {
        // An assigned unicast address can be bound locally. No packet is sent.
        std::net::UdpSocket::bind((ip, 0)).is_ok()
    }
    /// The client always logs its session off here.
    async fn stop(&self, child: &mut Child, _keep_session: bool) -> bool {
        stop(child).await
    }
}
async fn stop(child: &mut Child) -> bool {
    if let Ok(Some(status)) = child.try_wait() {
        return status.success();
    }
    if child.id().is_some() && PRIVATE_CONSOLE.load(std::sync::atomic::Ordering::Acquire) {
        // Broadcast only in the isolated one-shot helper console. OpenConnect
        // maps Ctrl+C to cancel; Ctrl+Break means detach and cannot be used.
        if unsafe { GenerateConsoleCtrlEvent(CTRL_C_EVENT, 0) } != 0
            && let Ok(Ok(status)) = timeout(Duration::from_secs(15), child.wait()).await
        {
            return status.success();
        }
    }
    let _ = child.kill().await;
    false
}
#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn private_pipe_accepts_a_local_client_and_rejects_duplicate_servers() {
        let id = uuid::Uuid::new_v4().to_string();
        let server = private_pipe(&id).unwrap();
        assert!(private_pipe(&id).is_err());
        let _client = ClientOptions::new().open(pipe_name(&id).unwrap()).unwrap();
        timeout(Duration::from_secs(5), server.connect())
            .await
            .unwrap()
            .unwrap();
        let mut pid = 0;
        assert_ne!(
            unsafe { GetNamedPipeClientProcessId(server.as_raw_handle().cast(), &mut pid) },
            0
        );
        assert_eq!(pid, std::process::id());
    }
    #[test]
    fn peer_verification_accepts_this_program_and_user() {
        verify_peer(std::process::id()).unwrap();
    }
    #[test]
    fn helper_id_is_canonical_v4_only() {
        assert!(pipe_name(&uuid::Uuid::new_v4().to_string()).is_ok());
        for id in ["", "../x", "00000000-0000-0000-0000-000000000000", "--help"] {
            assert!(pipe_name(id).is_err());
        }
    }
}
