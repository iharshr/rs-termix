//! Attached private keys. `identity.rs` owns the format, the device key and the
//! only code that seals or opens one.
use super::{SshError, error::internal};
use crate::identity;
use rs_termix_core::{Endpoint, Host, NewHost, Store, StoreError};
use zeroize::Zeroizing;

/// The attached key as PEM text, in memory only.
pub(super) async fn open(store: &Store, host: &Endpoint) -> Result<Zeroizing<String>, SshError> {
    let key = match identity::private_key(store, host).await {
        Ok(Some(key)) => key,
        // Removed since it was seen.
        Ok(None) => return Err(SshError::HostChanged),
        Err(error) => {
            return Err(match error.downcast_ref::<StoreError>() {
                // No such row.
                Some(StoreError::Other { code: None }) => SshError::HostChanged,
                Some(_) => internal(error),
                None => SshError::KeyLocked,
            });
        }
    };
    let text = std::str::from_utf8(&key).map_err(|_| SshError::KeyLocked)?;
    Ok(Zeroizing::new(text.to_owned()))
}

/// Save the host together with its key change.
pub(super) async fn attach(
    store: &Store,
    id: Option<&str>,
    draft: NewHost,
    key: Option<Zeroizing<String>>,
    remove: bool,
) -> anyhow::Result<Host> {
    identity::save(store, id.unwrap_or_default(), draft, key, remove).await
}
