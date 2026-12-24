//! Per-user, non-roaming VPN secrets. Generic credential blobs use raw UTF-8.
use anyhow::{Result, ensure};
use windows_sys::Win32::{
    Foundation::{ERROR_NOT_FOUND, GetLastError},
    Security::Credentials::{
        CRED_MAX_CREDENTIAL_BLOB_SIZE, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW,
        CredDeleteW, CredFree, CredReadW, CredWriteW,
    },
};
use zeroize::{Zeroize, Zeroizing};

const UNAVAILABLE: &str = "System VPN credential store unavailable or credential missing";

fn target(key: &str) -> Result<Vec<u16>> {
    ensure!(
        key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit()),
        "Invalid VPN credential identifier"
    );
    Ok(format!("rs-termix:VPN:{key}")
        .encode_utf16()
        .chain(Some(0))
        .collect())
}

async fn blocking<T: Send + 'static>(
    operation: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(operation)
        .await
        .map_err(|_| anyhow::anyhow!(UNAVAILABLE))?
}

pub(super) async fn set(key: &str, secret: &str) -> Result<()> {
    let mut name = target(key)?;
    ensure!(
        !secret.is_empty() && secret.len() <= CRED_MAX_CREDENTIAL_BLOB_SIZE as usize,
        "Invalid VPN credential size"
    );
    let mut blob = Zeroizing::new(secret.as_bytes().to_vec());
    blocking(move || {
        let record = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: name.as_mut_ptr(),
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: blob.as_mut_ptr(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            ..Default::default()
        };
        ensure!(unsafe { CredWriteW(&record, 0) } != 0, UNAVAILABLE);
        Ok(())
    })
    .await
}

struct Credential(*mut CREDENTIALW);
impl Drop for Credential {
    fn drop(&mut self) {
        // CredRead returns one allocation; erase its secret before releasing it.
        unsafe {
            let record = &mut *self.0;
            if !record.CredentialBlob.is_null() && record.CredentialBlobSize > 0 {
                std::slice::from_raw_parts_mut(
                    record.CredentialBlob,
                    record.CredentialBlobSize as usize,
                )
                .zeroize();
            }
            CredFree(self.0.cast());
        }
    }
}

pub(super) async fn get(key: &str) -> Result<Zeroizing<String>> {
    let name = target(key)?;
    blocking(move || {
        let mut raw = std::ptr::null_mut();
        ensure!(
            unsafe { CredReadW(name.as_ptr(), CRED_TYPE_GENERIC, 0, &mut raw) } != 0
                && !raw.is_null(),
            UNAVAILABLE
        );
        let allocation = Credential(raw);
        let record = unsafe { &*allocation.0 };
        ensure!(
            record.Type == CRED_TYPE_GENERIC
                && record.Persist == CRED_PERSIST_LOCAL_MACHINE
                && record.CredentialBlobSize > 0
                && record.CredentialBlobSize <= CRED_MAX_CREDENTIAL_BLOB_SIZE
                && !record.CredentialBlob.is_null(),
            "Invalid system VPN credential"
        );
        let bytes = unsafe {
            std::slice::from_raw_parts(record.CredentialBlob, record.CredentialBlobSize as usize)
        };
        let text = std::str::from_utf8(bytes)
            .map_err(|_| anyhow::anyhow!("Invalid system VPN credential"))?;
        Ok(Zeroizing::new(text.to_owned()))
    })
    .await
}

fn remove(name: &[u16]) -> Result<()> {
    if unsafe { CredDeleteW(name.as_ptr(), CRED_TYPE_GENERIC, 0) } == 0 {
        ensure!(unsafe { GetLastError() } == ERROR_NOT_FOUND, UNAVAILABLE);
    }
    Ok(())
}
pub(super) async fn delete(key: &str) -> Result<()> {
    let name = target(key)?;
    blocking(move || remove(&name)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_scoped_and_reject_arbitrary_targets() {
        let name = target(&"a".repeat(64)).unwrap();
        assert!(String::from_utf16_lossy(&name).starts_with("rs-termix:VPN:"));
        for key in ["", "other-application", &"g".repeat(64)] {
            assert!(target(key).is_err());
        }
    }

    #[tokio::test]
    #[ignore = "Uses only a fresh synthetic credential on a disposable Windows runner"]
    async fn native_vpn_keyring_roundtrip() {
        let key = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        struct Cleanup(Vec<u16>);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = remove(&self.0);
            }
        }
        let _cleanup = Cleanup(target(&key).unwrap());
        let synthetic = "synthetic VPN UTF-8: café 测试";
        set(&key, synthetic).await.unwrap();
        assert_eq!(get(&key).await.unwrap().as_str(), synthetic);
        delete(&key).await.unwrap();
        assert!(get(&key).await.is_err());
        delete(&key).await.unwrap();
    }
}
