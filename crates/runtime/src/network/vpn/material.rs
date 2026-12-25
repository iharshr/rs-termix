//! Certificates and keys of a VPN: sealed with the device key in the database, and as
//! private files for a client that can only read files.
use super::{Password, VpnError};
use rs_termix_core::{
    Store,
    vpn_material::{Bundle, KeyState, Material},
};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

/// A sealed bundle opens only for the profile it was sealed for.
fn context(id: &str) -> Vec<u8> {
    [b"rs-termix/vpn-material/1\0", id.as_bytes()].concat()
}

/// For the database. May wait for the system's key store.
pub(crate) fn seal(id: &str, bundle: &Bundle) -> anyhow::Result<Vec<u8>> {
    crate::identity::seal_bytes(&context(id), &bundle.to_json())
}

/// The stored bundle of a profile. None: this device has none.
pub(crate) async fn open(store: &Store, id: &str) -> Result<Option<Bundle>, VpnError> {
    let stored = store.vpn_material(id).await;
    let Some((_, sealed)) = stored.map_err(|_| VpnError::Internal)? else {
        return Ok(None);
    };
    let id = id.to_owned();
    tokio::task::spawn_blocking(move || {
        let json = crate::identity::open_bytes(&context(&id), &sealed).ok()?;
        Bundle::from_json(&json).ok()
    })
    .await
    .ok()
    .flatten()
    .map(Some)
    .ok_or(VpnError::KeyLocked)
}

/// Whether the passphrase unlocks the key. None: it cannot be checked here, so the client
/// decides.
pub(crate) async fn check_passphrase(bundle: &Bundle, passphrase: &Password) -> Option<bool> {
    if bundle.key_state() != Some(KeyState::Encrypted) {
        return None;
    }
    let key = Zeroizing::new(bundle.get(Material::Key)?.to_vec());
    let passphrase = passphrase.clone();
    tokio::task::spawn_blocking(move || {
        crate::ssh::unlocks(std::str::from_utf8(&key).ok()?, &passphrase.0)
    })
    .await
    .ok()?
}

/// Files that only this user can read. Dropping it deletes them.
#[allow(dead_code)] // scaffold: removed by vpn-openconnect and vpn-openvpn
pub(super) struct PrivateFiles {
    folder: PathBuf,
    paths: BTreeMap<Material, PathBuf>,
}
#[allow(dead_code)] // scaffold: removed by vpn-openconnect and vpn-openvpn
impl PrivateFiles {
    /// In a new folder that belongs to this database.
    pub(super) fn create(db: &Path, bundle: &Bundle) -> Result<Self, VpnError> {
        let base = platform::base().ok_or(VpnError::Internal)?;
        let hash = crate::instance::database_hash(db).map_err(|_| VpnError::Internal)?;
        Self::create_in(&base, &hash, bundle, platform::confined())
    }
    pub(super) fn paths(&self) -> &BTreeMap<Material, PathBuf> {
        &self.paths
    }

    fn create_in(
        base: &Path,
        hash: &str,
        bundle: &Bundle,
        confined: bool,
    ) -> Result<Self, VpnError> {
        let mut folder = base.to_owned();
        for name in ["rs-termix", hash] {
            folder.push(name);
            platform::folder(&folder, false).map_err(|_| VpnError::Internal)?;
        }
        folder.push(format!("vpn-{}", uuid::Uuid::new_v4()));
        platform::folder(&folder, true).map_err(|_| VpnError::Internal)?;
        // From here on, an error deletes the folder.
        let mut files = Self {
            folder,
            paths: BTreeMap::new(),
        };
        if confined {
            platform::relabel(&files.folder).map_err(|_| VpnError::KeyAccess)?;
        }
        for kind in Material::ALL {
            let Some(data) = bundle.get(kind) else {
                continue;
            };
            let end = if kind == Material::Pkcs12 {
                "p12"
            } else {
                "pem"
            };
            let path = files.folder.join(format!("{}.{end}", kind.name()));
            let mut file = platform::file(&path).map_err(|_| VpnError::Internal)?;
            files.paths.insert(kind, path.clone());
            if confined {
                platform::relabel(&path).map_err(|_| VpnError::KeyAccess)?;
            }
            std::io::Write::write_all(&mut file, data).map_err(|_| VpnError::Internal)?;
        }
        Ok(files)
    }
}
impl Drop for PrivateFiles {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

/// Delete what a killed process of this database left behind. Call it with the database
/// lock held.
pub(crate) fn sweep(db: &Path) {
    if let (Some(base), Ok(hash)) = (platform::base(), crate::instance::database_hash(db)) {
        sweep_in(&base, &hash);
    }
}
fn sweep_in(base: &Path, hash: &str) {
    let folder = base.join("rs-termix").join(hash);
    let real = |path: &Path| std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir());
    // Never through a link.
    if !real(&base.join("rs-termix")) || !real(&folder) {
        return;
    }
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let ours = entry.file_name().to_string_lossy().starts_with("vpn-");
        if ours && entry.file_type().is_ok_and(|t| t.is_dir()) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

#[cfg(unix)]
mod platform {
    use std::{
        fs::{DirBuilder, File, OpenOptions},
        io,
        os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
        path::{Path, PathBuf},
    };

    /// A folder of this user alone that a restart empties. Never `/tmp`.
    #[cfg(target_os = "linux")]
    pub(super) fn base() -> Option<PathBuf> {
        std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    }
    #[cfg(target_os = "macos")]
    pub(super) fn base() -> Option<PathBuf> {
        use std::os::unix::ffi::OsStringExt;
        let mut path = vec![0u8; 1024];
        // SAFETY: the buffer is as long as stated.
        let length = unsafe {
            libc::confstr(
                libc::_CS_DARWIN_USER_TEMP_DIR,
                path.as_mut_ptr().cast(),
                path.len(),
            )
        };
        if !(2..=path.len()).contains(&length) {
            return None;
        }
        // Without the final zero.
        path.truncate(length - 1);
        let path = PathBuf::from(std::ffi::OsString::from_vec(path));
        path.is_absolute().then_some(path)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    pub(super) fn base() -> Option<PathBuf> {
        None
    }

    pub(super) fn folder(path: &Path, new: bool) -> io::Result<()> {
        match DirBuilder::new().mode(0o700).create(path) {
            Err(e) if !new && e.kind() == io::ErrorKind::AlreadyExists => (),
            result => result?,
        }
        let found = std::fs::symlink_metadata(path)?;
        let parent = std::fs::metadata(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
        // Ours like its parent, no link, and closed to everybody else.
        if found.is_dir() && found.uid() == parent.uid() && found.mode() & 0o077 == 0 {
            return Ok(());
        }
        Err(io::ErrorKind::PermissionDenied.into())
    }

    /// Exclusive creation also refuses a link.
    pub(super) fn file(path: &Path) -> io::Result<File> {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
    }

    /// Whether SELinux keeps the VPN plugins away from ordinary files of the user.
    pub(super) fn confined() -> bool {
        cfg!(target_os = "linux")
            && std::fs::read("/sys/fs/selinux/enforce").is_ok_and(|v| v.starts_with(b"1"))
    }

    /// `user:role:TYPE:level`, with the type that the plugins may read.
    #[cfg(target_os = "linux")]
    pub(super) fn certificate_context(current: &str) -> Option<String> {
        let mut fields: Vec<_> = current.trim_end_matches('\0').splitn(4, ':').collect();
        *fields.get_mut(2)? = "home_cert_t";
        Some(fields.join(":"))
    }
    #[cfg(target_os = "linux")]
    pub(super) fn relabel(path: &Path) -> io::Result<()> {
        use rustix::fs::{XattrFlags, lgetxattr, lsetxattr};
        const NAME: &str = "security.selinux";
        let mut current = [0u8; 1024];
        let length = lgetxattr(path, NAME, &mut current)?;
        let current = std::str::from_utf8(&current[..length]).ok();
        let context = current
            .and_then(certificate_context)
            .ok_or(io::ErrorKind::InvalidData)?;
        let context = [context.as_bytes(), b"\0"].concat();
        Ok(lsetxattr(path, NAME, &context, XattrFlags::empty())?)
    }
    #[cfg(not(target_os = "linux"))]
    pub(super) fn relabel(_path: &Path) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(windows)]
mod platform {
    use std::{
        fs::{File, OpenOptions},
        io,
        os::windows::ffi::OsStrExt,
        path::{Path, PathBuf},
    };
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::{
            Authorization::{
                ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
            },
            SECURITY_ATTRIBUTES,
        },
        Storage::FileSystem::CreateDirectoryW,
    };

    pub(super) fn base() -> Option<PathBuf> {
        std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    }

    /// Only for the owner and SYSTEM, with nothing inherited. What is created inside
    /// inherits this.
    pub(super) fn folder(path: &Path, new: bool) -> io::Result<()> {
        let wide =
            |text: &std::ffi::OsStr| -> Vec<u16> { text.encode_wide().chain(Some(0)).collect() };
        let rule = wide("D:P(A;OICI;FA;;;OW)(A;OICI;FA;;;SY)".as_ref());
        let mut descriptor = std::ptr::null_mut();
        // SAFETY: a terminated string and a place for the result, which is freed below.
        let parsed = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                rule.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                std::ptr::null_mut(),
            )
        };
        if parsed == 0 {
            return Err(io::Error::last_os_error());
        }
        let attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        let name = wide(path.as_os_str());
        // SAFETY: both arguments live until after the call.
        let created = unsafe { CreateDirectoryW(name.as_ptr(), &attributes) } != 0;
        let error = io::Error::last_os_error();
        // SAFETY: allocated by the conversion above, and not used any more.
        unsafe { LocalFree(descriptor.cast()) };
        if !created && (new || error.kind() != io::ErrorKind::AlreadyExists) {
            return Err(error);
        }
        // A junction or link is no directory here.
        if std::fs::symlink_metadata(path)?.is_dir() {
            return Ok(());
        }
        Err(io::ErrorKind::PermissionDenied.into())
    }

    pub(super) fn file(path: &Path) -> io::Result<File> {
        OpenOptions::new().write(true).create_new(true).open(path)
    }
    pub(super) fn confined() -> bool {
        false
    }
    pub(super) fn relabel(_path: &Path) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Synthetic keys of the SSH tests.
    macro_rules! key {
        ($name:literal) => {
            include_bytes!(concat!("../../ssh/testdata/", $name))
        };
    }
    fn bundle(key: &[u8]) -> Bundle {
        let mut bundle = Bundle::new();
        bundle.insert(Material::Key, key).unwrap();
        bundle
    }

    #[tokio::test]
    async fn a_sealed_bundle_opens_only_here_and_for_its_profile() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("test.db");
        let store = Store::open(&db).await.unwrap();
        let spec = |name: &str| {
            serde_json::from_value(serde_json::json!({
                "name": name, "kind": "openconnect", "gateway": "vpn.invalid",
                "protocol": "anyconnect"
            }))
            .unwrap()
        };
        let key = bundle(key!("pkcs8_rsa"));
        let change = |sealed| rs_termix_core::MaterialChange::Replace {
            kinds: vec!["key".into()],
            ciphertext: sealed,
        };
        let ours = store
            .save_vpn(None, spec("A"), |id| {
                let sealed = seal(id, &key)?;
                let text = String::from_utf8_lossy(&sealed).into_owned();
                assert!(!text.contains("PRIVATE KEY"));
                Ok(change(sealed))
            })
            .await
            .unwrap();
        let opened = open(&store, &ours.id).await.ok().unwrap().unwrap();
        assert_eq!(opened.get(Material::Key), key.get(Material::Key));
        assert!(matches!(open(&store, "missing").await, Ok(None)));
        // Sealed for another profile, with another device key, or damaged.
        let (_, sealed) = store.vpn_material(&ours.id).await.unwrap().unwrap();
        let mut damaged = sealed.clone();
        *damaged.last_mut().unwrap() ^= 1;
        for wrong in [Some(sealed), Some(damaged), None] {
            let other = store
                .save_vpn(None, spec(&uuid::Uuid::new_v4().to_string()), |id| {
                    let foreign =
                        || crate::identity::seal_for_tests([7; 32], &context(id), &key.to_json());
                    Ok(change(wrong.unwrap_or_else(foreign)))
                })
                .await
                .unwrap();
            assert_eq!(
                open(&store, &other.id).await.err(),
                Some(VpnError::KeyLocked)
            );
        }
    }

    #[tokio::test]
    async fn passphrases_are_checked_where_the_reader_knows_the_key() {
        let check = async |key: &[u8], passphrase: &str| {
            check_passphrase(&bundle(key), &Password(passphrase.into())).await
        };
        for key in [&key!("pkcs8_rsa_encrypted")[..], key!("pkcs1_rsa_aes128")] {
            assert_eq!(check(key, PASSPHRASE).await, Some(true));
            assert_eq!(check(key, "wrong").await, Some(false));
        }
        // Not encrypted, or with a cipher that the reader lacks.
        for key in [&key!("pkcs8_rsa")[..], key!("pkcs1_rsa_aes256")] {
            assert_eq!(check(key, PASSPHRASE).await, None);
        }
        let mut pkcs12 = Bundle::new();
        pkcs12
            .insert(Material::Pkcs12, &[0x30, 3, 2, 1, 3])
            .unwrap();
        assert_eq!(
            check_passphrase(&pkcs12, &Password("any".into())).await,
            None
        );
        // PBES1 with DES: known to be encrypted, but not to this reader.
        let old = "-----BEGIN ENCRYPTED PRIVATE KEY-----\nMCkwGwYJKoZIhvcNAQUDMA4ECAABAgMEBQYHAgIIAAQKAAECAwQFBgcICQ==\n-----END ENCRYPTED PRIVATE KEY-----\n";
        assert_ne!(check(old.as_bytes(), "any").await, Some(true));
    }

    #[cfg(unix)]
    #[test]
    fn private_files_are_closed_to_others_and_go_away() {
        use std::os::unix::fs::PermissionsExt;
        let base = tempfile::tempdir().unwrap();
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let create =
            || PrivateFiles::create_in(base.path(), "abc", &bundle(key!("pkcs8_rsa")), false);
        let files = create().ok().unwrap();
        let path = files.paths()[&Material::Key].clone();
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(path.parent().unwrap()), 0o700);
        assert!(std::fs::read(&path).unwrap().starts_with(b"-----BEGIN"));
        drop(files);
        assert!(!path.parent().unwrap().exists());

        // What a killed process left goes at the next start, and nothing else.
        std::mem::forget(create().ok().unwrap());
        let ours = base.path().join("rs-termix/abc");
        let outside = base.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("file"), "kept").unwrap();
        std::os::unix::fs::symlink(&outside, ours.join("vpn-link")).unwrap();
        std::fs::create_dir(ours.join("other")).unwrap();
        sweep_in(base.path(), "abc");
        let mut left: Vec<_> = std::fs::read_dir(&ours)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(left, ["other", "vpn-link"]);
        assert!(outside.join("file").exists());

        // A folder that others can enter, or a link, is not used.
        std::fs::set_permissions(&ours, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(create().err(), Some(VpnError::Internal));
        std::fs::rename(&ours, base.path().join("moved")).unwrap();
        std::os::unix::fs::symlink(&outside, &ours).unwrap();
        assert_eq!(create().err(), Some(VpnError::Internal));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_selinux_type_is_replaced_and_the_rest_kept() {
        assert_eq!(
            platform::certificate_context("unconfined_u:object_r:user_tmp_t:s0:c1,c2\0").as_deref(),
            Some("unconfined_u:object_r:home_cert_t:s0:c1,c2")
        );
        assert_eq!(platform::certificate_context("unlabeled"), None);
    }

    const PASSPHRASE: &str = "synthetic";
}
