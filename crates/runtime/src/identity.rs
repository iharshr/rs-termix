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

/// Tests seal and open with this one and never touch the device key of the
/// person who runs them. Everything else is the code that users run.
#[cfg(test)]
fn device_key(_create: bool) -> Result<Secret> {
    Ok(Zeroizing::new([42; 32]))
}

// This key is separate from the database and any synced profile. Never create
// a replacement during decryption. A lost or inaccessible key must fail closed.
#[cfg(all(not(test), target_os = "linux"))]
fn device_key(create: bool) -> Result<Secret> {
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
    device_key_in(&dir, create)
}
#[cfg(target_os = "linux")]
fn device_key_in(dir: &std::path::Path, create: bool) -> Result<Secret> {
    use rustix::fs::{Mode, OFlags};
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    use std::{fs, io::Read};
    if create {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
    }
    let uid = rustix::process::geteuid().as_raw();
    let directory = rustix::fs::open(
        dir,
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

#[cfg(all(not(test), any(windows, target_os = "macos")))]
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
    seal_with(key, &serde_json::to_vec(endpoint)?, plaintext)
}
fn seal_with(key: &Secret, context: &[u8], plaintext: &[u8]) -> Result<Vec<u8>> {
    let nonce = XNonce::from(random::<24>()?);
    let mut out = nonce.to_vec();
    out.extend(
        cipher(key)
            .encrypt(
                &nonce,
                Payload {
                    msg: plaintext,
                    aad: context,
                },
            )
            .map_err(|_| anyhow!(KEY_STORE))?,
    );
    Ok(out)
}

fn unseal(key: &Secret, endpoint: &Endpoint, data: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    ensure!(data.len() <= LIMIT + 40, UNAVAILABLE);
    unseal_with(key, &serde_json::to_vec(endpoint)?, data)
}
fn unseal_with(key: &Secret, context: &[u8], data: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    ensure!(data.len() > 40, UNAVAILABLE);
    let nonce = XNonce::try_from(&data[..24]).map_err(|_| anyhow!(UNAVAILABLE))?;
    cipher(key)
        .decrypt(
            &nonce,
            Payload {
                msg: &data[24..],
                aad: context,
            },
        )
        .map(Zeroizing::new)
        .map_err(|_| anyhow!(UNAVAILABLE))
}

/// Seal other device-only data with the same key and format. `context` is authenticated:
/// only the same one opens the result. It must not be the JSON of an endpoint. Both calls
/// may wait for the system's key store.
pub(crate) fn seal_bytes(context: &[u8], plain: &[u8]) -> Result<Vec<u8>> {
    let key = device_key(true).map_err(|_| anyhow!(KEY_STORE))?;
    seal_with(&key, context, plain)
}
pub(crate) fn open_bytes(context: &[u8], sealed: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    let key = device_key(false).map_err(|_| anyhow!(KEY_STORE))?;
    unseal_with(&key, context, sealed)
}

/// As another device would have sealed it.
#[cfg(test)]
pub(crate) fn seal_for_tests(key: [u8; 32], context: &[u8], plain: &[u8]) -> Vec<u8> {
    seal_with(&Zeroizing::new(key), context, plain).unwrap()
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
    /// Read in process where possible, so attaching a key needs no OpenSSH.
    /// Formats only OpenSSH reads stay attachable for it.
    fn validate(text: &str) -> Result<()> {
        // Its header alone says "encrypted", so a damaged one would only show
        // up later, as a wrong passphrase.
        if text.starts_with("-----BEGIN ENCRYPTED PRIVATE KEY-----") {
            ensure!(encrypted_pkcs8(text).is_some(), INVALID);
        } else if text.contains("Proc-Type: 4,ENCRYPTED") {
            ensure!(encrypted_pem(text).is_some(), INVALID);
        }
        if crate::ssh::classify(text) != crate::ssh::KeyState::Unsupported {
            return Ok(());
        }
        let file = Self::materialize(text.as_bytes()).map_err(|_| anyhow!(KEY_STORE))?;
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

/// Split one DER element with this tag from what follows it.
fn der(bytes: &[u8], tag: u8) -> Option<(&[u8], &[u8])> {
    let (&[found, first], rest) = bytes.split_first_chunk::<2>()?;
    let (length, rest) = match first {
        0..=0x7f => (first.into(), rest),
        0x81..=0x84 => {
            let (length, rest) = rest.split_at_checked((first & 0x7f).into())?;
            let length = length.iter().fold(0, |n, &b| n << 8 | usize::from(b));
            (length, rest)
        }
        _ => return None,
    };
    (found == tag).then(|| rest.split_at_checked(length))?
}

/// Check the outline of a PKCS#8 EncryptedPrivateKeyInfo: a sequence of the
/// algorithm and the encrypted bytes. The rest needs the passphrase.
fn encrypted_pkcs8(text: &str) -> Option<()> {
    use base64::Engine as _;
    let body: String = text.lines().filter(|l| !l.starts_with("-----")).collect();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(body)
        .ok()?;
    let (info, after) = der(&bytes, 0x30)?;
    let (algorithm, rest) = der(info, 0x30)?;
    let (data, end) = der(rest, 0x04)?;
    der(algorithm, 0x06)?;
    (after.is_empty() && end.is_empty() && !data.is_empty()).then_some(())
}

/// Check the outline of a PEM key that OpenSSL encrypted itself: its headers and
/// whole cipher blocks, as many as the shortest key of its kind needs. More can
/// only be known with the passphrase: a whole line missing from the middle of a
/// long key is still taken for a wrong passphrase later.
fn encrypted_pem(text: &str) -> Option<()> {
    use base64::Engine as _;
    let mut lines = text.lines();
    // A key of 1024 bits, or of 256 bits without its optional public key.
    let least = match lines.next()? {
        "-----BEGIN RSA PRIVATE KEY-----" => 560,
        "-----BEGIN EC PRIVATE KEY-----" => 56,
        _ => return None,
    };
    (lines.next()?.trim_end() == "Proc-Type: 4,ENCRYPTED").then_some(())?;
    let (cipher, iv) = lines.next()?.strip_prefix("DEK-Info: ")?.split_once(',')?;
    // The IV of a block cipher is one block.
    let block = match cipher {
        "DES-CBC" | "DES-EDE3-CBC" => 8,
        "AES-128-CBC" | "AES-192-CBC" | "AES-256-CBC" => 16,
        _ => return None,
    };
    let iv = iv.trim_end();
    (iv.len() == 2 * block && iv.bytes().all(|b| b.is_ascii_hexdigit())).then_some(())?;
    let body: String = lines
        .map(str::trim_end)
        .take_while(|l| !l.starts_with("-----"))
        .collect();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(body)
        .ok()?;
    (bytes.len() >= least && bytes.len().is_multiple_of(block)).then_some(())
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
                Identity::validate(&value)?;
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
    let Some(bytes) = private_key(store, target).await? else {
        return Ok(None);
    };
    tokio::task::spawn_blocking(move || Identity::materialize(&bytes))
        .await
        .context(UNAVAILABLE)?
        .map(Some)
        .map_err(|_| anyhow!(UNAVAILABLE))
}

/// The attached key, decrypted in memory only. Fails if the host changed.
pub(crate) async fn private_key(
    store: &Store,
    target: &Endpoint,
) -> Result<Option<Zeroizing<Vec<u8>>>> {
    let Some(blob) = store.encrypted_identity(target).await? else {
        return Ok(None);
    };
    let target = target.clone();
    tokio::task::spawn_blocking(move || unseal(&device_key(false)?, &target, &blob))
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
            Identity::validate(&value)?;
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
    fn other_data_opens_only_with_its_context_and_device_key() {
        let sealed = seal_bytes(b"vpn/a", b"planted-secret").unwrap();
        assert_eq!(sealed.len(), 14 + 40);
        assert!(!sealed.windows(7).any(|w| w == b"planted"));
        assert_eq!(&**open_bytes(b"vpn/a", &sealed).unwrap(), b"planted-secret");
        assert!(open_bytes(b"vpn/b", &sealed).is_err());
        assert!(open_bytes(b"vpn/a", &sealed[..40]).is_err());
        let other = Zeroizing::new([7; 32]);
        let error = unseal_with(&other, b"vpn/a", &sealed).unwrap_err();
        assert_eq!(error.to_string(), UNAVAILABLE);
        // Larger than any SSH key, as a VPN bundle can be.
        let large = vec![b'x'; 199_960];
        let sealed = seal_bytes(b"vpn/a", &large).unwrap();
        assert_eq!(sealed.len(), 200_000);
        assert_eq!(&**open_bytes(b"vpn/a", &sealed).unwrap(), &large);
    }
    #[test]
    fn keys_are_checked_without_openssh() {
        for text in [
            include_str!("ssh/testdata/openssh_ed25519"),
            include_str!("ssh/testdata/pkcs8_rsa_encrypted"),
        ] {
            Identity::validate(&normalize(text).unwrap()).unwrap();
        }
    }
    #[test]
    fn damaged_encrypted_keys_are_refused() {
        let good = include_str!("ssh/testdata/pkcs8_rsa_encrypted");
        let mut lines: Vec<_> = good.trim().lines().collect();
        lines.remove(5);
        let shortened = lines.join("\n");
        let wrap = |body| {
            format!(
                "-----BEGIN ENCRYPTED PRIVATE KEY-----\n{body}\n-----END ENCRYPTED PRIVATE KEY-----"
            )
        };
        for text in [
            shortened,
            wrap("bm90IGEga2V5"), // "not a key"
            wrap("%%%"),
            wrap(""),
            wrap("MAA="),     // an empty sequence
            wrap("MIT/////"), // longer than the text
        ] {
            let error = Identity::validate(&normalize(&text).unwrap()).unwrap_err();
            assert_eq!(error.to_string(), INVALID, "{text}");
        }
    }
    #[test]
    fn damaged_legacy_encrypted_keys_are_refused() {
        let aes128 = include_str!("ssh/testdata/pkcs1_rsa_aes128");
        let validate = |text: &str| Identity::validate(&normalize(text)?);
        for text in [
            aes128,
            include_str!("ssh/testdata/pkcs1_rsa_aes256"),
            include_str!("ssh/testdata/sec1_ecdsa_encrypted"),
            include_str!("ssh/testdata/sec1_ecdsa_encrypted_no_public"),
            include_str!("ssh/testdata/sec1_ecdsa_encrypted_no_public_des3"),
        ] {
            assert!(encrypted_pem(&normalize(text).unwrap()).is_some());
            validate(text).unwrap();
        }
        validate(aes128).unwrap();
        validate(&aes128.replace('\n', "\r\n")).unwrap();

        let lines: Vec<_> = aes128.trim().lines().collect();
        let (head, body) = lines.split_at(4);
        let (end, body) = body.split_last().unwrap();
        let build = |head: &[&str], body: &[&str]| [head, body, &[*end]].concat().join("\n");
        let cut = &body[0][..40];
        let shorter: Vec<_> = body.iter().map(|_| cut).collect();
        for (what, text) in [
            ("empty", build(head, &[])),
            ("garbage", build(head, &["%%% not base64 %%%"])),
            ("too short", build(head, &body[..3])),
            (
                "cut in a line",
                build(head, &[&body[..15], &[cut]].concat()),
            ),
            ("cut lines", build(head, &shorter[..13])),
            ("no IV", build(&[head[0], head[1], ""], body)),
            (
                "short IV",
                build(&[head[0], head[1], "DEK-Info: AES-128-CBC,2EE9", ""], body),
            ),
            (
                "unknown cipher",
                build(&[head[0], head[1], "DEK-Info: ROT-13,00", ""], body),
            ),
        ] {
            let error = validate(&text).unwrap_err();
            assert_eq!(error.to_string(), INVALID, "{what}");
        }
    }
    #[tokio::test]
    async fn saved_keys_open_only_for_their_destination() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("keys.db")).await.unwrap();
        let draft = |port| NewHost {
            name: "Synthetic".into(),
            address: "demo.invalid".into(),
            port,
            username: "tester".into(),
            folder: String::new(),
            tags: vec![],
            pinned: false,
        };
        let text = include_str!("ssh/testdata/openssh_ed25519");
        let bad = Some(Zeroizing::new("not a key".to_owned()));
        assert!(save(&store, "", draft(22), bad, false).await.is_err());
        assert!(store.list_hosts().await.unwrap().is_empty());
        let key = Some(Zeroizing::new(text.to_owned()));
        let host = save(&store, "", draft(22), key, false).await.unwrap();
        let endpoint = Endpoint::from(&host);
        let blob = store.encrypted_identity(&endpoint).await.unwrap().unwrap();
        assert!(!blob.windows(8).any(|w| text.as_bytes().starts_with(w)));
        let open = private_key(&store, &endpoint).await.unwrap().unwrap();
        assert_eq!(&**open, normalize(text).unwrap().as_bytes());
        // The same bytes under another destination.
        let moved = store.save_host(None, draft(23), |_| Ok(KeyChange::Replace(blob)));
        let moved = Endpoint::from(&moved.await.unwrap());
        let error = private_key(&store, &moved).await.unwrap_err();
        assert_eq!(error.to_string(), UNAVAILABLE);
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn device_key_must_be_private_and_whole() {
        use std::{
            fs::{Permissions, set_permissions, write},
            os::unix::fs::PermissionsExt,
        };
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("rs-termix").join("device");
        // Opening a key never creates one.
        assert!(device_key_in(&dir, false).is_err());
        assert!(!dir.exists());
        let created = device_key_in(&dir, true).unwrap();
        for create in [false, true] {
            assert_eq!(device_key_in(&dir, create).unwrap(), created);
        }
        let path = dir.join("ssh.key");
        let mode = |path: &std::path::Path, mode| {
            set_permissions(path, Permissions::from_mode(mode)).unwrap()
        };
        mode(&path, 0o640);
        assert!(device_key_in(&dir, true).is_err());
        mode(&path, 0o600);
        mode(&dir, 0o755);
        assert!(device_key_in(&dir, true).is_err());
        mode(&dir, 0o700);
        write(&path, [5; 31]).unwrap();
        assert!(device_key_in(&dir, true).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), [5; 31]);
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
