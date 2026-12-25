//! Whether only administrators can replace this program. Its portable copy asks for
//! elevation, so another program that could change it would become administrator too.
use super::*;
use std::path::{Component, Path, Prefix};
use windows_sys::Win32::{
    Foundation::{ERROR_SUCCESS, GENERIC_ALL, GENERIC_WRITE},
    Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_SIZE_INFORMATION, AclSizeInformation,
        Authorization::{ConvertStringSidToSidW, GetNamedSecurityInfoW, SE_FILE_OBJECT},
        DACL_SECURITY_INFORMATION, GetAce, GetAclInformation, INHERIT_ONLY_ACE, IsWellKnownSid,
        OWNER_SECURITY_INFORMATION, PSID, WinBuiltinAdministratorsSid, WinLocalSystemSid,
    },
    Storage::FileSystem::{
        DELETE, FILE_ADD_FILE, FILE_ADD_SUBDIRECTORY, FILE_DELETE_CHILD, WRITE_DAC, WRITE_OWNER,
    },
};

/// Owner of the files that belong to Windows itself.
const TRUSTED_INSTALLER: &str = "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";
const ALLOWED: u8 = 0;
const DENIED: u8 = 1;

struct Local(*mut core::ffi::c_void);
impl Drop for Local {
    fn drop(&mut self) {
        // SAFETY: allocated by the call that returned it, and freed once.
        unsafe {
            LocalFree(self.0);
        }
    }
}
fn administrator(sid: PSID, installer: &Local) -> bool {
    // SAFETY: both point to valid security identifiers.
    unsafe {
        IsWellKnownSid(sid, WinBuiltinAdministratorsSid) != 0
            || IsWellKnownSid(sid, WinLocalSystemSid) != 0
            || EqualSid(sid, installer.0) != 0
    }
}
/// Rights that let somebody replace what is at this path, for everyone else.
fn protected(path: &Path, rights: u32) -> Option<()> {
    let mut installer = std::ptr::null_mut();
    // SAFETY: a terminated string and a writable pointer.
    let made = unsafe { ConvertStringSidToSidW(wide(TRUSTED_INSTALLER).as_ptr(), &mut installer) };
    if made == 0 {
        return None;
    }
    let installer = Local(installer);
    let (mut owner, mut acl): (PSID, *mut ACL) = (std::ptr::null_mut(), std::ptr::null_mut());
    let mut descriptor = std::ptr::null_mut();
    // SAFETY: every output is writable. `owner` and `acl` point into `descriptor`.
    let read = unsafe {
        GetNamedSecurityInfoW(
            wide(path).as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            std::ptr::null_mut(),
            &mut acl,
            std::ptr::null_mut(),
            &mut descriptor,
        )
    };
    if read != ERROR_SUCCESS {
        return None;
    }
    let _descriptor = Local(descriptor);
    // Without a list everyone may do everything.
    if owner.is_null() || acl.is_null() || !administrator(owner, &installer) {
        return None;
    }
    let mut size = ACL_SIZE_INFORMATION::default();
    // SAFETY: the buffer has the size that is given.
    let read = unsafe {
        GetAclInformation(
            acl,
            (&mut size as *mut ACL_SIZE_INFORMATION).cast(),
            std::mem::size_of_val(&size) as u32,
            AclSizeInformation,
        )
    };
    if read == 0 {
        return None;
    }
    for index in 0..size.AceCount {
        let mut entry = std::ptr::null_mut();
        // SAFETY: the index is within the list.
        if unsafe { GetAce(acl, index, &mut entry) } == 0 {
            return None;
        }
        // SAFETY: every entry starts with this header.
        let header = unsafe { &*entry.cast::<ACE_HEADER>() };
        if u32::from(header.AceFlags) & INHERIT_ONLY_ACE != 0 || header.AceType == DENIED {
            continue;
        }
        if header.AceType != ALLOWED {
            return None;
        }
        // SAFETY: the type says so. The identifier starts at the last field.
        let (mask, sid) = unsafe {
            let entry = entry.cast::<ACCESS_ALLOWED_ACE>();
            ((*entry).Mask, (&raw mut (*entry).SidStart).cast())
        };
        if mask & rights != 0 && !administrator(sid, &installer) {
            return None;
        }
    }
    Some(())
}

/// The program, its folder and every folder above it.
pub(super) fn trusted(path: &Path) -> bool {
    let change = DELETE | WRITE_DAC | WRITE_OWNER | GENERIC_ALL | GENERIC_WRITE;
    // For a file the first two mean writing and appending.
    let content = change | FILE_ADD_FILE | FILE_ADD_SUBDIRECTORY | FILE_DELETE_CHILD;
    let Ok(resolved) = path.canonicalize() else {
        return false;
    };
    // A drive of this computer, and not through a link that somebody could redirect.
    let local = matches!(
        resolved.components().next(),
        Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::VerbatimDisk(_))
    );
    let text = resolved.to_string_lossy();
    let plain = text.strip_prefix(r"\\?\").unwrap_or(&text);
    let given = path.to_string_lossy();
    let given = given.strip_prefix(r"\\?\").unwrap_or(&given);
    if !local || !given.eq_ignore_ascii_case(plain) {
        return false;
    }
    let count = resolved.ancestors().count();
    resolved.is_file()
        && resolved.ancestors().enumerate().all(|(i, part)| {
            // Windows lets every user add folders to the root of a drive, but not remove any.
            let rights = if i + 1 == count {
                content & !FILE_ADD_SUBDIRECTORY
            } else {
                content
            };
            protected(part, rights).is_some()
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_administrators_can_change_windows_itself() {
        let mut buffer = [0u16; 260];
        // SAFETY: the buffer has the size that is given.
        let n = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
        let system = PathBuf::from(String::from_utf16_lossy(&buffer[..n]));
        assert!(trusted(&system.join("cmd.exe")));

        let folder = tempfile::tempdir().unwrap();
        let program = folder.path().join("rs-termix.exe");
        std::fs::write(&program, "synthetic").unwrap();
        assert!(!trusted(&program));
        assert!(!trusted(&system.join("does-not-exist.exe")));
        assert!(!trusted(&system));
    }
}
