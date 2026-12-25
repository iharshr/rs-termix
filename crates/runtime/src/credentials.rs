//! Opt-in, database-scoped operating-system credential storage.
use anyhow::{Result, bail};
use zeroize::Zeroizing;

fn validate(key: &str) -> Result<()> {
    if key.is_empty() || key.len() > 128 || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("Invalid credential identifier");
    }
    Ok(())
}

async fn store(key: &str, secret: &str, label: &str) -> Result<()> {
    validate(key)?;
    if secret.is_empty() || secret.len() > 32768 || secret.contains(['\n', '\r', '\0']) {
        bail!("Invalid device credential");
    }
    platform::set(key, secret, label).await
}
pub(super) async fn set(key: &str, secret: &str) -> Result<()> {
    store(key, secret, "rs-termix encrypted sync").await
}
#[cfg(windows)]
mod windows_vpn;

#[cfg(all(not(test), windows))]
pub(super) async fn set_vpn(key: &str, secret: &str) -> Result<()> {
    validate(key)?;
    windows_vpn::set(key, secret).await
}
#[cfg(any(test, not(windows)))]
pub(super) async fn set_vpn(key: &str, secret: &str) -> Result<()> {
    store(key, secret, "rs-termix VPN login").await
}
pub(super) async fn get_vpn(key: &str) -> Result<Zeroizing<String>> {
    validate(key)?;
    #[cfg(all(not(test), windows))]
    return windows_vpn::get(key).await;
    #[cfg(any(test, not(windows)))]
    platform::get(key).await
}
/// Whether an entry can be read without a dialog that unlocks the store. True if there is
/// no such entry. On macOS the Keychain cannot be asked, so it can still show one.
pub(super) async fn unlocked(key: &str) -> bool {
    let valid = validate(key).is_ok();
    #[cfg(any(test, target_os = "linux"))]
    return valid && platform::unlocked(key).await;
    #[cfg(not(any(test, target_os = "linux")))]
    valid
}
pub(super) async fn delete_vpn(key: &str) -> Result<()> {
    validate(key)?;
    #[cfg(all(not(test), windows))]
    return windows_vpn::delete(key).await;
    #[cfg(any(test, not(windows)))]
    platform::delete(key).await
}
/// SSH passwords and key passphrases, each remembered at the user's request.
/// Read and removed with `get` and `delete`.
pub(super) async fn set_ssh(key: &str, secret: &str) -> Result<()> {
    store(key, secret, "rs-termix SSH login").await
}
/// Whether this device has a credential store at all. It can still be locked.
pub(super) async fn available() -> bool {
    #[cfg(test)]
    return true;
    #[cfg(all(not(test), target_os = "linux"))]
    return service::available().await;
    #[cfg(all(not(test), not(target_os = "linux")))]
    return cfg!(any(target_os = "windows", target_os = "macos"));
}
pub(super) async fn get(key: &str) -> Result<Zeroizing<String>> {
    validate(key)?;
    platform::get(key).await
}
pub(super) async fn delete(key: &str) -> Result<()> {
    validate(key)?;
    platform::delete(key).await
}

/// The tool alone is not enough: something has to provide the Secret Service.
#[cfg(all(not(test), target_os = "linux"))]
mod service {
    use std::time::{Duration, Instant};

    const NAME: &str = "org.freedesktop.secrets";
    /// The network page asks every two seconds.
    const FRESH: Duration = Duration::from_secs(10);

    pub(super) async fn available() -> bool {
        static LAST: tokio::sync::Mutex<Option<(Instant, bool)>> =
            tokio::sync::Mutex::const_new(None);
        if !std::path::Path::new("/usr/bin/secret-tool").is_file() {
            return false;
        }
        let mut last = LAST.lock().await;
        if let Some((at, found)) = *last
            && at.elapsed() < FRESH
        {
            return found;
        }
        let probe = async { provided(&zbus::Connection::session().await.ok()?).await };
        let found = matches!(
            tokio::time::timeout(Duration::from_secs(3), probe).await,
            Ok(Some(true))
        );
        *last = Some((Instant::now(), found));
        found
    }

    /// Running, or started by the bus on first use. This starts and unlocks nothing.
    async fn provided(bus: &zbus::Connection) -> Option<bool> {
        for method in ["ListNames", "ListActivatableNames"] {
            let reply = bus
                .call_method(
                    Some("org.freedesktop.DBus"),
                    "/org/freedesktop/DBus",
                    Some("org.freedesktop.DBus"),
                    method,
                    &(),
                )
                .await
                .ok()?;
            let names: Vec<String> = reply.body().deserialize().ok()?;
            if names.iter().any(|name| name == NAME) {
                return Some(true);
            }
        }
        Some(false)
    }
}

#[cfg(all(not(test), target_os = "linux"))]
mod platform {
    use super::*;
    use std::process::Stdio;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn run(
        action: &str,
        key: &str,
        secret: Option<&str>,
        label: &str,
    ) -> Result<Zeroizing<String>> {
        let mut command = tokio::process::Command::new("/usr/bin/secret-tool");
        command.arg(action);
        if action == "store" {
            command.args(["--label", label]);
        }
        command
            .args(["application", "rs-termix", "key", key])
            .stdin(if secret.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let mut child = command
            .spawn()
            .map_err(|_| anyhow::anyhow!("System credential store unavailable"))?;
        let operation = async {
            if let Some(secret) = secret {
                let mut input = child
                    .stdin
                    .take()
                    .ok_or_else(|| anyhow::anyhow!("System credential store unavailable"))?;
                input.write_all(secret.as_bytes()).await?;
                input.write_all(b"\n").await?;
                input.shutdown().await?;
            }
            let mut output = Zeroizing::new(Vec::new());
            let stdout = child
                .stdout
                .take()
                .ok_or_else(|| anyhow::anyhow!("System credential store unavailable"))?;
            stdout.take(32770).read_to_end(&mut output).await?;
            if output.len() > 32768 {
                bail!("System credential response too large");
            }
            let status = child.wait().await?;
            if !status.success() {
                bail!("System credential store unavailable or credential missing");
            }
            let text = std::str::from_utf8(&output)
                .map_err(|_| anyhow::anyhow!("Invalid system credential"))?;
            Ok(Zeroizing::new(
                text.trim_end_matches(['\r', '\n']).to_owned(),
            ))
        };
        match tokio::time::timeout(std::time::Duration::from_secs(20), operation).await {
            Ok(Ok(value)) => Ok(value),
            _ => {
                let _ = child.kill().await;
                bail!("System credential store unavailable or operation cancelled");
            }
        }
    }
    pub(super) async fn set(key: &str, secret: &str, label: &str) -> Result<()> {
        run("store", key, Some(secret), label).await.map(|_| ())
    }
    pub(super) async fn get(key: &str) -> Result<Zeroizing<String>> {
        run("lookup", key, None, "").await
    }
    pub(super) async fn delete(key: &str) -> Result<()> {
        if let Err(err) = run("clear", key, None, "").await {
            // secret-tool also fails when the item was deleted in the OS.
            // Confirm absence without reading secrets or unlocking anything.
            if !matches!(search(key).await, Some((false, false))) {
                return Err(err);
            }
        }
        Ok(())
    }
    pub(super) async fn unlocked(key: &str) -> bool {
        matches!(search(key).await, Some((true, _) | (_, false)))
    }
    /// Whether there are open and locked entries. Reads no secret and unlocks nothing.
    async fn search(key: &str) -> Option<(bool, bool)> {
        use zbus::zvariant::OwnedObjectPath;
        let found = async {
            let bus = zbus::Connection::session().await.ok()?;
            let attrs =
                std::collections::HashMap::from([("application", "rs-termix"), ("key", key)]);
            let response = bus
                .call_method(
                    Some("org.freedesktop.secrets"),
                    "/org/freedesktop/secrets",
                    Some("org.freedesktop.Secret.Service"),
                    "SearchItems",
                    &(attrs,),
                )
                .await
                .ok()?;
            let (open, locked): (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) =
                response.body().deserialize().ok()?;
            Some((!open.is_empty(), !locked.is_empty()))
        };
        tokio::time::timeout(std::time::Duration::from_secs(3), found)
            .await
            .ok()?
    }
}

#[cfg(all(not(test), any(target_os = "windows", target_os = "macos")))]
use system as platform;

#[cfg(any(target_os = "macos", all(windows, not(test))))]
mod system {
    use super::*;
    async fn operation<T: Send + 'static>(
        key: &str,
        action: impl FnOnce(keyring::Entry) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let key = key.to_owned();
        tokio::task::spawn_blocking(move || {
            let entry = keyring::Entry::new("rs-termix", &key)
                .map_err(|_| anyhow::anyhow!("System credential store unavailable"))?;
            action(entry)
        })
        .await
        .map_err(|_| anyhow::anyhow!("System credential operation interrupted"))?
    }
    pub(super) async fn set(key: &str, secret: &str, _: &str) -> Result<()> {
        let secret = Zeroizing::new(secret.to_owned());
        operation(key, move |entry| {
            entry
                .set_password(&secret)
                .map_err(|_| anyhow::anyhow!("Could not remember device credentials"))
        })
        .await
    }
    pub(super) async fn get(key: &str) -> Result<Zeroizing<String>> {
        operation(key, |entry| {
            entry
                .get_password()
                .map(Zeroizing::new)
                .map_err(|_| anyhow::anyhow!("Device credentials unavailable"))
        })
        .await
    }
    pub(super) async fn delete(key: &str) -> Result<()> {
        operation(key, |entry| match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(_) => bail!("Could not forget device credentials"),
        })
        .await
    }

    #[cfg(all(test, target_os = "macos"))]
    #[tokio::test]
    #[ignore = "Only on a disposable macOS runner with a throwaway default keychain"]
    async fn native_vpn_keyring_roundtrip() {
        let key = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let value = "Synthetic VPN login · café";
        set(&key, value, "rs-termix VPN login").await.unwrap();
        let read = get(&key).await;
        delete(&key).await.unwrap();
        assert_eq!(read.unwrap().as_str(), value);
        assert!(get(&key).await.is_err());
        delete(&key).await.unwrap();
    }
}

#[cfg(not(any(test, target_os = "linux", target_os = "windows", target_os = "macos")))]
mod platform {
    use super::*;
    pub(super) async fn set(_: &str, _: &str, _: &str) -> Result<()> {
        bail!("System credential store unsupported")
    }
    pub(super) async fn get(_: &str) -> Result<Zeroizing<String>> {
        bail!("System credential store unsupported")
    }
    pub(super) async fn delete(_: &str) -> Result<()> {
        bail!("System credential store unsupported")
    }
}

#[cfg(test)]
mod platform {
    use super::*;
    use std::{
        collections::BTreeMap,
        sync::{LazyLock, Mutex},
    };
    /// Storing this value fails, like a locked or full credential store.
    pub(in super::super) const REFUSED: &str = "fixture-refused-by-the-keyring";
    /// Reading this value would show a dialog, and deleting it fails.
    pub(in super::super) const LOCKED: &str = "fixture-locked-in-the-keyring";
    /// Storing this value waits for ever, like a dialog that nobody answers.
    pub(in super::super) const HANGS: &str = "fixture-hangs-in-the-keyring";
    static ENTRIES: LazyLock<Mutex<BTreeMap<String, Zeroizing<String>>>> =
        LazyLock::new(Default::default);
    /// Texts that are held, and whether an entry with one arrived.
    static HELD: LazyLock<Mutex<BTreeMap<String, bool>>> = LazyLock::new(Default::default);
    /// Storing a value with this text waits until [`release`].
    pub(in super::super) fn hold(text: &str) {
        HELD.lock().unwrap().insert(text.into(), false);
    }
    pub(in super::super) fn arrived(text: &str) -> bool {
        HELD.lock().unwrap().get(text) == Some(&true)
    }
    pub(in super::super) fn release(text: &str) {
        HELD.lock().unwrap().remove(text);
    }
    /// Whether any entry has this text.
    pub(in super::super) fn stored(text: &str) -> bool {
        let entries = ENTRIES.lock().unwrap();
        entries.values().any(|value| value.contains(text))
    }
    fn held(value: &str) -> bool {
        let mut held = HELD.lock().unwrap();
        let found = held.iter_mut().find(|(text, _)| value.contains(&***text));
        found.map(|(_, arrived)| *arrived = true).is_some()
    }
    pub(super) async fn set(key: &str, value: &str, _: &str) -> Result<()> {
        while held(value) {
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
        if value.contains(REFUSED) {
            bail!("Test credential store refused the entry");
        }
        if value.contains(HANGS) {
            std::future::pending::<()>().await;
        }
        ENTRIES
            .lock()
            .unwrap()
            .insert(key.to_owned(), Zeroizing::new(value.to_owned()));
        Ok(())
    }
    pub(super) async fn get(key: &str) -> Result<Zeroizing<String>> {
        ENTRIES
            .lock()
            .unwrap()
            .get(key)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("Missing test credentials"))
    }
    pub(super) async fn delete(key: &str) -> Result<()> {
        if !unlocked(key).await {
            bail!("Test credential store is locked");
        }
        ENTRIES.lock().unwrap().remove(key);
        Ok(())
    }
    pub(super) async fn unlocked(key: &str) -> bool {
        let entries = ENTRIES.lock().unwrap();
        entries.get(key).is_none_or(|value| !value.contains(LOCKED))
    }
}

#[cfg(test)]
pub(super) use platform::{HANGS, LOCKED, REFUSED, arrived, hold, release, stored};

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn ssh_entries_round_trip_and_failures_store_nothing() {
        let key = uuid::Uuid::new_v4().simple().to_string();
        super::set_ssh(&key, "synthetic").await.unwrap();
        assert_eq!(super::get(&key).await.unwrap().as_str(), "synthetic");
        super::delete(&key).await.unwrap();
        for value in ["", "two\nlines", super::REFUSED] {
            assert!(super::set_ssh(&key, value).await.is_err());
        }
        assert!(super::get(&key).await.is_err());
        assert!(super::available().await);
    }
    #[test]
    fn identifiers_are_bounded_hex() {
        assert!(super::validate("0123abcd").is_ok());
        for invalid in ["", "bad key", "--option", "not-hex", &"a".repeat(129)] {
            assert!(super::validate(invalid).is_err());
        }
    }
}
