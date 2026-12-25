//! Demand-start LocalSystem broker. SCM arguments identify only a one-shot pipe
//! and its owner; they never authorize a peer or select an executable.
use super::*;
use std::sync::atomic::{AtomicPtr, Ordering};
use tokio::{io::AsyncWriteExt, sync::Notify, time::Instant};
use windows_sys::Win32::{
    Foundation::ERROR_SERVICE_ALREADY_RUNNING,
    Security::{IsWellKnownSid, RevertToSelf, TokenSessionId, WinLocalSystemSid},
    System::{
        Pipes::ImpersonateNamedPipeClient,
        RemoteDesktop::*,
        Services::*,
        Threading::{GetCurrentThread, OpenThreadToken},
    },
};
const NAME: &str = "rs-termix-vpn";
struct Service(SC_HANDLE);
unsafe impl Send for Service {}
impl Drop for Service {
    fn drop(&mut self) {
        unsafe {
            CloseServiceHandle(self.0);
        }
    }
}
fn open(access: u32) -> anyhow::Result<Service> {
    let manager =
        Service(unsafe { OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT) });
    ensure!(!manager.0.is_null(), "Cannot open service manager.");
    let service = Service(unsafe { OpenServiceW(manager.0, wide(NAME).as_ptr(), access) });
    ensure!(!service.0.is_null(), "VPN service unavailable.");
    Ok(service)
}
fn protected_image(image: &std::path::Path) -> bool {
    [CSIDL_PROGRAM_FILES, CSIDL_PROGRAM_FILESX86]
        .into_iter()
        .filter_map(program_files)
        .filter_map(|root| root.join("rs-termix/rs-termix.exe").canonicalize().ok())
        .any(|expected| image == expected)
}
pub(crate) fn installed() -> bool {
    // Only the installed application can use the privileged broker. Portable
    // copies retain the existing per-session UAC behavior.
    std::env::current_exe()
        .and_then(|p| p.canonicalize())
        .is_ok_and(|p| protected_image(&p))
}
pub(crate) fn check_service() -> bool {
    open(SERVICE_START | SERVICE_QUERY_STATUS).is_ok()
}
fn status(service: &Service) -> anyhow::Result<SERVICE_STATUS_PROCESS> {
    let mut status: SERVICE_STATUS_PROCESS = unsafe { std::mem::zeroed() };
    let mut needed = 0;
    ensure!(
        unsafe {
            QueryServiceStatusEx(
                service.0,
                SC_STATUS_PROCESS_INFO,
                (&mut status as *mut SERVICE_STATUS_PROCESS).cast(),
                std::mem::size_of_val(&status) as u32,
                &mut needed,
            )
        } != 0,
        "Cannot inspect VPN service."
    );
    Ok(status)
}
fn process(pid: u32) -> anyhow::Result<Handle> {
    let handle = Handle(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) });
    ensure!(!handle.0.is_null(), "Cannot inspect VPN process.");
    let mut image = vec![0u16; 32768];
    let mut len = image.len() as u32;
    ensure!(
        unsafe { QueryFullProcessImageNameW(handle.0, 0, image.as_mut_ptr(), &mut len) } != 0,
        "Cannot inspect VPN image."
    );
    let path = PathBuf::from(String::from_utf16_lossy(&image[..len as usize])).canonicalize()?;
    ensure!(
        protected_image(&path),
        "VPN peer is not the installed application."
    );
    Ok(handle)
}
fn system_token(handle: HANDLE) -> anyhow::Result<()> {
    let bytes = user(handle)?;
    let user = unsafe { &*bytes.as_ptr().cast::<TOKEN_USER>() };
    ensure!(
        unsafe { IsWellKnownSid(user.User.Sid, WinLocalSystemSid) } != 0,
        "VPN service requires LocalSystem."
    );
    Ok(())
}
/// How long one service may take to end before the next connection gives up.
const BETWEEN: Duration = Duration::from_secs(10);
/// Returns once the service has stopped. A portable helper has no service.
pub(in super::super) fn ended() -> BoxFuture<'static, Result<(), VpnError>> {
    Box::pin(async {
        if !installed() {
            return Ok(());
        }
        let deadline = Instant::now() + BETWEEN;
        loop {
            let state = open(SERVICE_QUERY_STATUS).and_then(|service| status(&service));
            if state.is_ok_and(|s| s.dwCurrentState == SERVICE_STOPPED) {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(VpnError::Cleanup);
            }
            sleep(Duration::from_millis(100)).await;
        }
    })
}
pub(super) async fn connect(server: &NamedPipeServer, id: &str) -> anyhow::Result<()> {
    let id = id.to_owned();
    let service = tokio::task::spawn_blocking(move || -> anyhow::Result<Service> {
        let service = open(SERVICE_START | SERVICE_QUERY_STATUS)?;
        let id = wide(id);
        let pid = wide(std::process::id().to_string());
        let args = [id.as_ptr(), pid.as_ptr()];
        let deadline = std::time::Instant::now() + BETWEEN;
        // The service of the last connection can still be ending.
        while unsafe { StartServiceW(service.0, args.len() as u32, args.as_ptr()) } == 0 {
            // SAFETY: no arguments, directly after the call that failed.
            let busy = unsafe { GetLastError() } == ERROR_SERVICE_ALREADY_RUNNING;
            if !busy || std::time::Instant::now() >= deadline {
                return Err(VpnError::Activation.into());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(service)
    })
    .await??;
    timeout(Duration::from_secs(30), server.connect())
        .await
        .context("VPN service timed out.")??;
    let mut pid = 0;
    ensure!(
        unsafe { GetNamedPipeClientProcessId(server.as_raw_handle().cast(), &mut pid) } != 0,
        "Cannot inspect VPN service peer."
    );
    let state = status(&service)?;
    ensure!(
        state.dwProcessId != 0
            && state.dwProcessId == pid
            && state.dwCurrentState == SERVICE_RUNNING,
        "VPN service process mismatch."
    );
    let _peer = process(pid)?;
    timeout(Duration::from_secs(5), async {
        loop {
            server.readable().await?;
            let mut byte = [255];
            match server.try_read(&mut byte) {
                Ok(1) if byte[0] == 0 => return Ok::<_, anyhow::Error>(()),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => continue,
                _ => anyhow::bail!("Invalid VPN service greeting."),
            }
        }
    })
    .await??;
    // Identification-only impersonation allows inspection without requiring a
    // medium-integrity desktop to open the LocalSystem process token. Always
    // revert before returning to application code or performing any operation.
    ensure!(
        unsafe { ImpersonateNamedPipeClient(server.as_raw_handle().cast()) } != 0,
        "Cannot identify VPN service token."
    );
    let mut raw = std::ptr::null_mut();
    let opened = unsafe { OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut raw) };
    let reverted = unsafe { RevertToSelf() };
    // Failure to revert is unrecoverable: do not run application code using
    // another security context.
    if reverted == 0 {
        std::process::abort();
    }
    ensure!(opened != 0, "Cannot inspect VPN service token.");
    let identity = Handle(raw);
    system_token(identity.0)?;
    Ok(())
}
fn local_user(pid: u32) -> anyhow::Result<Handle> {
    let peer = process(pid)?;
    let t = token(peer.0)?;
    let mut session: u32 = 0;
    let mut needed = 0;
    ensure!(
        unsafe {
            GetTokenInformation(
                t.0,
                TokenSessionId,
                (&mut session as *mut u32).cast(),
                4,
                &mut needed,
            )
        } != 0
            && session != 0,
        "VPN requires an interactive session."
    );
    // Remote Desktop counts too, as long as somebody uses the session.
    let mut state = std::ptr::null_mut();
    let mut size = 0;
    ensure!(
        unsafe {
            WTSQuerySessionInformationW(
                std::ptr::null_mut(),
                session,
                WTSConnectState,
                &mut state,
                &mut size,
            )
        } != 0,
        "Cannot verify the session."
    );
    let active = size as usize >= std::mem::size_of::<WTS_CONNECTSTATE_CLASS>()
        && !state.is_null()
        && unsafe { state.cast::<WTS_CONNECTSTATE_CLASS>().read_unaligned() } == WTSActive;
    unsafe {
        WTSFreeMemory(state.cast());
    }
    ensure!(active, "VPN requires an active interactive session.");
    let mut session_token = std::ptr::null_mut();
    ensure!(
        unsafe { WTSQueryUserToken(session, &mut session_token) } != 0,
        "Cannot verify interactive user."
    );
    let session_token = Handle(session_token);
    let a = user(t.0)?;
    let b = user(session_token.0)?;
    ensure!(
        unsafe {
            EqualSid(
                (*a.as_ptr().cast::<TOKEN_USER>()).User.Sid,
                (*b.as_ptr().cast::<TOKEN_USER>()).User.Sid,
            )
        } != 0,
        "VPN peer is not the interactive session user."
    );
    Ok(peer)
}
unsafe fn argument(argv: *mut *mut u16, index: usize) -> anyhow::Result<String> {
    let ptr = unsafe { *argv.add(index) };
    ensure!(!ptr.is_null(), "Invalid VPN service argument.");
    let mut len = 0;
    while len < 128 && unsafe { *ptr.add(len) } != 0 {
        len += 1;
    }
    ensure!(len < 128, "Invalid VPN service argument.");
    Ok(String::from_utf16(unsafe {
        std::slice::from_raw_parts(ptr, len)
    })?)
}
/// Windows stops the service or shuts down: the same graceful end as a closed pipe.
static STOP: Notify = Notify::const_new();
static STATUS: AtomicPtr<core::ffi::c_void> = AtomicPtr::new(std::ptr::null_mut());
unsafe extern "system" fn control(code: u32) {
    if !matches!(code, SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN) {
        return;
    }
    let handle = STATUS.load(Ordering::Acquire);
    if !handle.is_null() {
        report(handle, SERVICE_STOP_PENDING, 0);
    }
    // Remembered if nobody waits yet.
    STOP.notify_one();
}
fn report(handle: SERVICE_STATUS_HANDLE, state: u32, error: u32) {
    let status = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: if state == SERVICE_RUNNING {
            SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN
        } else {
            0
        },
        dwWin32ExitCode: error,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: 0,
        // The client may first have to finish its routing script.
        dwWaitHint: if state == SERVICE_STOP_PENDING {
            30_000
        } else {
            0
        },
    };
    unsafe {
        SetServiceStatus(handle, &status);
    }
}
unsafe extern "system" fn main(argc: u32, argv: *mut *mut u16) {
    let handle = unsafe { RegisterServiceCtrlHandlerW(wide(NAME).as_ptr(), Some(control)) };
    if handle.is_null() {
        return;
    }
    STATUS.store(handle, Ordering::Release);
    report(handle, SERVICE_RUNNING, 0);
    let result = (|| -> anyhow::Result<()> {
        system_token(token(unsafe { GetCurrentProcess() })?.0)?;
        ensure!(
            argc == 3 && !argv.is_null(),
            "Invalid VPN service invocation."
        );
        let id = unsafe { argument(argv, 1) }?;
        let name = pipe_name(&id)?;
        let pid: u32 = unsafe { argument(argv, 2) }?.parse()?;
        // Keep the verified process handle alive through the connection/session,
        // preventing PID reuse from changing the authenticated identity.
        let _peer = local_user(pid)?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        runtime.block_on(async {
            let client = ClientOptions::new().open(name)?;
            let mut actual = 0;
            ensure!(
                unsafe { GetNamedPipeServerProcessId(client.as_raw_handle().cast(), &mut actual) }
                    != 0
                    && actual == pid,
                "VPN pipe owner mismatch."
            );
            let _verified = local_user(actual)?;
            let mut client = client;
            client.write_u8(0).await?;
            client.flush().await?;
            super::super::tunnel::serve_channel(client, STOP.notified()).await
        })
    })();
    STATUS.store(std::ptr::null_mut(), Ordering::Release);
    report(handle, SERVICE_STOPPED, if result.is_ok() { 0 } else { 31 });
}
/// Call synchronously before constructing Tokio. Dispatcher failure is fatal;
/// invoking --vpn-service from an ordinary shell never runs the privileged body.
pub(crate) fn service_main() -> anyhow::Result<()> {
    let mut name = wide(NAME);
    let table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: name.as_mut_ptr(),
            lpServiceProc: Some(main),
        },
        SERVICE_TABLE_ENTRYW {
            lpServiceName: std::ptr::null_mut(),
            lpServiceProc: None,
        },
    ];
    ensure!(
        unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) } != 0,
        "VPN service must be started by Windows SCM."
    );
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn arbitrary_images_are_rejected() {
        assert!(!protected_image(std::path::Path::new(
            r"C:\Users\Public\rs-termix.exe"
        )));
    }
    #[test]
    fn service_arguments_preserve_valid_values() {
        let mut text = wide("12345");
        let mut argv = [text.as_mut_ptr()];
        assert_eq!(unsafe { argument(argv.as_mut_ptr(), 0) }.unwrap(), "12345");
    }
    #[test]
    fn ordinary_user_is_not_system() {
        // Run by the unprivileged Windows CI job, never as a real service.
        assert!(system_token(token(unsafe { GetCurrentProcess() }).unwrap().0).is_err());
    }
    #[test]
    fn service_arguments_are_bounded() {
        let mut text = vec![65u16; 129];
        let mut argv = [text.as_mut_ptr()];
        assert!(unsafe { argument(argv.as_mut_ptr(), 0) }.is_err());
    }
}
