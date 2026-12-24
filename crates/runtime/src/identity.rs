//! Explicit per-destination OpenSSH identities, entirely local to this device.
//! Store only authenticated ciphertext in SQLite. Never accept a client path.
use anyhow::{Context, Result, anyhow, bail, ensure};
use chacha20poly1305::{
    KeyInit, XChaCha20Poly1305, XNonce,
    aead::{Aead, Payload},
};
use rs_termix_core::{Endpoint, Host, KeyChange, NewHost, Store};
use std::{io::Write, path::PathBuf, process::Stdio};
use zeroize::Zeroizing;

const INVALID: &str = "Choose a valid OpenSSH or PEM private key up to 64 KiB.";
const UNAVAILABLE: &str = "Cannot unlock this SSH key on this device. Reattach it in Edit Host.";
const KEY_STORE: &str =
    "Cannot access the local SSH key store. Check your account and permissions.";
const LIMIT: usize = 65536;
type Secret = Zeroizing<[u8; 32]>;

fn random<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|_| anyhow!(KEY_STORE))?;
    Ok(bytes)
}

// This key is separate from the database and any synced profile. Never create
// a replacement during decryption. A lost or inaccessible key must fail closed.
#[cfg(target_os = "linux")]
fn device_key(create: bool) -> Result<Secret> {
    use rustix::fs::{Mode, OFlags};
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    use std::{fs, io::Read};
    let dir = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .map(|p| p.join(".config"))
        })
        .context(KEY_STORE)?
        .join("rs-termix")
        .join("device");
    if create {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)?;
    }
    let uid = rustix::process::geteuid().as_raw();
    let directory = rustix::fs::open(
        &dir,
        OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::RDONLY,
        Mode::empty(),
    )?;
    let stat = rustix::fs::fstat(&directory)?;
    ensure!(stat.st_uid == uid && stat.st_mode & 0o077 == 0, KEY_STORE);
    let path = "ssh.key";
    if create {
        match rustix::fs::openat(
            &directory,
            path,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC,
            Mode::from_bits_truncate(0o600),
        ) {
            Ok(fd) => {
                let key = Zeroizing::new(random::<32>()?);
                let mut file = fs::File::from(fd);
                file.write_all(&key[..])?;
                file.sync_all()?;
                return Ok(key);
            }
            Err(rustix::io::Errno::EXIST) => {}
            Err(e) => return Err(e.into()),
        }
    }
    let fd = rustix::fs::openat(
        &directory,
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let mut file = fs::File::from(fd);
    let meta = file.metadata()?;
    ensure!(
        meta.is_file()
            && meta.len() == 32
            && meta.uid() == uid
            && meta.mode() & 0o077 == 0
            && meta.nlink() == 1,
        KEY_STORE
    );
    let mut key = Zeroizing::new([0; 32]);
    file.read_exact(&mut key[..])?;
    Ok(key)
}

#[cfg(any(windows, target_os = "macos"))]
fn device_key(create: bool) -> Result<Secret> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    // Concurrent first attachments must not initialize different device keys.
    static KEYRING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = KEYRING.lock().map_err(|_| anyhow!(KEY_STORE))?;
    let entry = keyring::Entry::new("rs-termix", "ssh-device-v1")?;
    let value = match entry.get_password() {
        Ok(value) => Zeroizing::new(value),
        Err(keyring::Error::NoEntry) if create => {
            let key = Zeroizing::new(random::<32>()?);
            entry.set_password(&Zeroizing::new(STANDARD.encode(&key[..])))?;
            return Ok(key);
        }
        Err(_) => bail!(KEY_STORE),
    };
    let mut key = Zeroizing::new([0; 32]);
    ensure!(
        STANDARD
            .decode_slice(value.as_bytes(), &mut key[..])
            .map_err(|_| anyhow!(KEY_STORE))?
            == 32,
        KEY_STORE
    );
    Ok(key)
}

fn cipher(key: &Secret) -> XChaCha20Poly1305 {
    XChaCha20Poly1305::new((&**key).into())
}

fn seal(key: &Secret, endpoint: &Endpoint, plaintext: &[u8]) -> Result<Vec<u8>> {
    let nonce = XNonce::from(random::<24>()?);
    let mut out = nonce.to_vec();
    let aad = serde_json::to_vec(endpoint)?;
    out.extend(
        cipher(key)
            .encrypt(
                &nonce,
                Payload {
                    msg: plaintext,
                    aad: &aad,
                },
            )
            .map_err(|_| anyhow!(KEY_STORE))?,
    );
    Ok(out)
}

fn unseal(key: &Secret, endpoint: &Endpoint, data: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    ensure!((41..=LIMIT + 40).contains(&data.len()), UNAVAILABLE);
    let nonce = XNonce::try_from(&data[..24]).map_err(|_| anyhow!(UNAVAILABLE))?;
    let aad = serde_json::to_vec(endpoint)?;
    cipher(key)
        .decrypt(
            &nonce,
            Payload {
                msg: &data[24..],
                aad: &aad,
            },
        )
        .map(Zeroizing::new)
        .map_err(|_| anyhow!(UNAVAILABLE))
}

/// Keep the private handle alive until its OpenSSH child exits. On Linux no
/// plaintext file is ever linked into a directory, even on abnormal exit.
pub(crate) struct Identity {
    #[cfg(target_os = "linux")]
    _file: std::fs::File,
    #[cfg(any(windows, target_os = "macos"))]
    _file: tempfile::NamedTempFile,
    path: PathBuf,
}

impl Identity {
    fn materialize(bytes: &[u8]) -> Result<Self> {
        #[cfg(target_os = "linux")]
        {
            use rustix::fs::{MemfdFlags, Mode, fchmod, memfd_create};
            use std::os::fd::AsRawFd;
            let mut file =
                std::fs::File::from(memfd_create("rs-termix-identity", MemfdFlags::CLOEXEC)?);
            fchmod(&file, Mode::from_bits_truncate(0o600))?;
            file.write_all(bytes)?;
            let path = PathBuf::from(format!(
                "/proc/{}/fd/{}",
                std::process::id(),
                file.as_raw_fd()
            ));
            ensure!(path.is_file(), UNAVAILABLE);
            Ok(Self { _file: file, path })
        }
        #[cfg(any(windows, target_os = "macos"))]
        {
            // tempfile creates mode 0600 on macOS. On Windows use the local
            // user's AppData directory, never a shared temporary directory.
            #[cfg(windows)]
            let mut file = tempfile::NamedTempFile::new_in(PathBuf::from(
                std::env::var_os("LOCALAPPDATA").context(KEY_STORE)?,
            ))?;
            #[cfg(target_os = "macos")]
            let mut file = tempfile::NamedTempFile::new()?;
            file.write_all(bytes)?;
            file.flush()?;
            Ok(Self {
                path: file.path().to_owned(),
                _file: file,
            })
        }
    }
    fn validate(bytes: &[u8]) -> Result<()> {
        let file = Self::materialize(bytes).map_err(|_| anyhow!(KEY_STORE))?;
        #[cfg(windows)]
        let program = r"C:\Windows\System32\OpenSSH\ssh-keygen.exe";
        #[cfg(not(windows))]
        let program = "/usr/bin/ssh-keygen";
        // Empty passphrase means no interactive prompt during validation.
        // Passphrase-protected keys can prompt later inside an SSH terminal.
        let mut cmd = std::process::Command::new(program);
        cmd.env_clear()
            .env("LC_ALL", "C")
            .args(["-y", "-P", "", "-f"])
            .arg(&file.path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.env("SystemRoot", r"C:\Windows")
                .creation_flags(0x08000000);
        }
        let result = cmd
            .output()
            .context("Install OpenSSH ssh-keygen to validate private keys.")?;
        let protected = String::from_utf8_lossy(&result.stderr).contains("incorrect passphrase");
        ensure!(result.status.success() || protected, INVALID);
        Ok(())
    }
}

fn normalize(text: &str) -> Result<Zeroizing<String>> {
    ensure!(text.len() <= LIMIT && !text.contains('\0'), INVALID);
    let mut value = Zeroizing::new(text.trim().replace("\r\n", "\n"));
    let mut lines = value.lines();
    let Some(kind) = lines
        .next()
        .and_then(|s| s.strip_prefix("-----BEGIN "))
        .and_then(|s| s.strip_suffix("-----"))
    else {
        bail!(INVALID)
    };
    ensure!(
        matches!(
            kind,
            "OPENSSH PRIVATE KEY"
                | "RSA PRIVATE KEY"
                | "EC PRIVATE KEY"
                | "PRIVATE KEY"
                | "ENCRYPTED PRIVATE KEY"
        ),
        INVALID
    );
    ensure!(
        value.ends_with(&format!("-----END {kind}-----"))
            && value.matches("-----BEGIN ").count() == 1
            && value.matches("-----END ").count() == 1,
        INVALID
    );
    value.push('\n');
    ensure!(value.len() <= LIMIT, INVALID);
    Ok(value)
}

pub(crate) async fn save(
    store: &Store,
    id: &str,
    draft: NewHost,
    key: Option<Zeroizing<String>>,
    remove: bool,
) -> Result<Host> {
    ensure!(
        !(remove && key.is_some()),
        "Choose either replace or remove for this key."
    );
    let prepared = if let Some(text) = key {
        Some(
            tokio::task::spawn_blocking(move || {
                let value = normalize(&text)?;
                Identity::validate(value.as_bytes())?;
                let master = device_key(true).map_err(|_| anyhow!(KEY_STORE))?;
                Ok::<_, anyhow::Error>((value, master))
            })
            .await
            .context(KEY_STORE)??,
        )
    } else {
        None
    };
    store
        .save_host((!id.is_empty()).then_some(id), draft, move |host| {
            if let Some((value, master)) = prepared {
                return Ok(KeyChange::Replace(seal(
                    &master,
                    &Endpoint::from(host),
                    value.as_bytes(),
                )?));
            }
            Ok(if remove {
                KeyChange::Remove
            } else {
                KeyChange::Keep
            })
        })
        .await
        .map_err(|_| {
            anyhow!(
                "Check the host fields and whether this username, server and port already exist."
            )
        })
}

pub(crate) async fn resolve(store: &Store, target: &Endpoint) -> Result<Option<Identity>> {
    if target.id.is_empty() || crate::terminal::flags().iter().any(|s| s == "-i") {
        return Ok(None);
    }
    let Some(blob) = store.encrypted_identity(target).await? else {
        return Ok(None);
    };
    let target = target.clone();
    tokio::task::spawn_blocking(move || {
        let master = device_key(false)?;
        let bytes = unseal(&master, &target, &blob)?;
        Identity::materialize(&bytes)
    })
    .await
    .context(UNAVAILABLE)?
    .map(Some)
    .map_err(|_| anyhow!(UNAVAILABLE))
}

pub(crate) fn flags(identity: Option<&Identity>) -> Vec<std::ffi::OsString> {
    let mut args: Vec<_> = crate::terminal::flags()
        .iter()
        .map(std::ffi::OsString::from)
        .collect();
    if let Some(key) = identity {
        args.extend([
            "-i".into(),
            key.path.as_os_str().into(),
            "-oIdentitiesOnly=yes".into(),
            "-oIdentityAgent=none".into(),
        ]);
    }
    args
}

/// Import uses the same parser and device encryption as Edit Host. Preview never
/// creates a device key or writes an identity.
pub(crate) async fn import_termix(
    store: &Store,
    bytes: &[u8],
    apply: bool,
    include_keys: bool,
) -> Result<rs_termix_core::ImportReport> {
    store
        .import_termix_keys(bytes, apply, include_keys, |host, text, write| {
            let value = normalize(text)?;
            Identity::validate(value.as_bytes())?;
            if write {
                let master = device_key(true).map_err(|_| anyhow!(KEY_STORE))?;
                Ok(Some(seal(
                    &master,
                    &Endpoint::from(host),
                    value.as_bytes(),
                )?))
            } else {
                Ok(None)
            }
        })
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn device_secret_and_exact_destination_are_required() {
        let key = Zeroizing::new([31; 32]);
        let endpoint = Endpoint {
            id: "a".into(),
            address: "demo.invalid".into(),
            username: "user".into(),
            port: 22,
        };
        let data = seal(&key, &endpoint, b"synthetic identity").unwrap();
        assert_eq!(
            &**unseal(&key, &endpoint, &data).unwrap(),
            b"synthetic identity"
        );
        let mut other = endpoint.clone();
        other.id = "b".into();
        assert!(unseal(&key, &other, &data).is_err());
        other = endpoint.clone();
        other.username = "other".into();
        assert!(unseal(&key, &other, &data).is_err());
        assert!(unseal(&Zeroizing::new([32; 32]), &endpoint, &data).is_err());
        assert!(unseal(&key, &endpoint, &[]).is_err());
    }
    #[test]
    fn reject_public_malformed_and_oversize_keys() {
        for value in [
            "ssh-ed25519 test",
            "not a key",
            "-----BEGIN PUBLIC KEY-----\ndata\n-----END PUBLIC KEY-----",
            &"x".repeat(65537),
        ] {
            assert!(normalize(value).is_err());
        }
    }
}
