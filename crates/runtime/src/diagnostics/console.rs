//! Release builds use the Windows GUI subsystem, so opening the desktop shows no
//! console window. Commands started from a terminal attach to it here.
use std::os::windows::io::IntoRawHandle;
use windows_sys::Win32::{
    Foundation::{HANDLE, INVALID_HANDLE_VALUE},
    Storage::FileSystem::{FILE_TYPE_UNKNOWN, GetFileType},
    System::Console::{
        ATTACH_PARENT_PROCESS, AttachConsole, GetConsoleWindow, GetStdHandle, STD_ERROR_HANDLE,
        STD_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle,
    },
    UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW},
};

const STREAMS: [(STD_HANDLE, &str); 3] = [
    (STD_INPUT_HANDLE, "CONIN$"),
    (STD_OUTPUT_HANDLE, "CONOUT$"),
    (STD_ERROR_HANDLE, "CONOUT$"),
];

/// A standard handle that refers to an open file, pipe or console.
fn stream(id: STD_HANDLE) -> Option<HANDLE> {
    // SAFETY: both calls accept any value and only inspect the handle.
    unsafe {
        let handle = GetStdHandle(id);
        (!handle.is_null()
            && handle != INVALID_HANDLE_VALUE
            && GetFileType(handle) != FILE_TYPE_UNKNOWN)
            .then_some(handle)
    }
}

/// Use the invoking terminal for a command line. Call before any output and
/// before starting threads. Redirected streams, such as the pipes of an MCP
/// client, are left as they are.
pub(crate) fn attach_parent() {
    // Without arguments this is the desktop. The VPN service has no terminal,
    // and its helper allocates a private console.
    let Some(first) = std::env::args_os().nth(1) else {
        return;
    };
    if first.to_string_lossy().starts_with("--vpn-") {
        return;
    }
    let inherited = STREAMS.map(|(id, _)| stream(id));
    // Everything is redirected, or this build already has a console.
    if inherited.iter().all(Option::is_some) {
        return;
    }
    // SAFETY: no pointers. Fails harmlessly when the parent has no console.
    if unsafe { AttachConsole(ATTACH_PARENT_PROCESS) } == 0 {
        return;
    }
    for ((id, device), inherited) in STREAMS.into_iter().zip(inherited) {
        let handle = inherited.or_else(|| stream(id)).or_else(|| {
            std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(device)
                .ok()
                // The process keeps its standard handles until it exits.
                .map(|file| file.into_raw_handle() as HANDLE)
        });
        if let Some(handle) = handle {
            // SAFETY: the handle is open and stays open.
            unsafe { SetStdHandle(id, handle) };
        }
    }
}

/// Show a startup or crash error that nobody could read otherwise. Does nothing
/// if stderr is visible or captured, so automated runs never block on it.
pub(super) fn show_error(message: &str) {
    // SAFETY: no arguments.
    if stream(STD_ERROR_HANDLE).is_some() || !unsafe { GetConsoleWindow() }.is_null() {
        return;
    }
    let wide = |text: &str| text.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (text, title) = (wide(message), wide("rs-termix"));
    // SAFETY: both strings are NUL-terminated and outlive the call.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}
