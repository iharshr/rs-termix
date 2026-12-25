//! Broker protocol 2: a `u32` length and one JSON message per frame, at most 256 KiB.
use super::super::{Bundle, Stage, TunnelInfo, openconnect::helper};
use rs_termix_core::{OpenVpnSpec, valid_vpn_protocol, vpn_material::Material};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::io::{self, ErrorKind, Write};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use zeroize::Zeroizing;

#[cfg(any(windows, target_os = "macos"))]
pub(in crate::network::vpn) use super::client::start;

pub(super) const LIMIT: usize = 256 * 1024;
/// Passwords, passphrases and answers.
const SECRET: usize = 1024;
/// A session cookie is written by the gateway, and some are longer than a password.
const COOKIE: usize = 16 * 1024;
const USERNAME: usize = 256;

/// No `Debug`: it carries secrets. The broker checks every field again.
#[derive(Serialize, Deserialize)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub(in crate::network::vpn) enum ToBroker {
    OpenConnect {
        protocol: String,
        cookie: Zeroizing<String>,
        connect_url: Zeroizing<String>,
        fingerprint: Zeroizing<String>,
        resolve: Option<Zeroizing<String>>,
    },
    OpenVpn {
        spec: OpenVpnSpec,
        material: Bundle,
        username: Option<String>,
        password: Option<Zeroizing<String>>,
        passphrase: Option<Zeroizing<String>>,
    },
    Answer {
        value: Zeroizing<String>,
    },
    Stop {
        keep_session: bool,
    },
}
/// Never contains output of the client.
#[derive(Serialize, Deserialize)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub(in crate::network::vpn) enum FromBroker {
    Stage(Stage),
    Challenge {
        text: String,
        echo: bool,
    },
    Up(TunnelInfo),
    Info(TunnelInfo),
    Traffic {
        r#in: u64,
        out: u64,
    },
    Interrupted,
    Resumed,
    /// For `VpnError::from_code`.
    Failed {
        code: String,
    },
    Down {
        clean: bool,
    },
}

fn text(value: &str, most: usize) -> bool {
    (1..=most).contains(&value.len()) && !value.chars().any(char::is_control)
}
impl ToBroker {
    /// What the broker accepts. It holds no path, option or script, and nothing in it can
    /// add a line anywhere. Reading a `Bundle` has already rebuilt every certificate and key.
    pub(super) fn valid(&self) -> bool {
        match self {
            Self::OpenConnect {
                protocol,
                cookie,
                connect_url,
                fingerprint,
                resolve,
            } => {
                let resolve = resolve.as_ref().map(|r| r.as_str());
                valid_vpn_protocol(protocol)
                    && text(cookie, COOKIE)
                    && text(connect_url, 2048)
                    && text(fingerprint, 128)
                    && resolve.is_none_or(|r| text(r, 512))
                    && {
                        // The same rules as for the client's own output.
                        let mut raw = Zeroizing::new(String::with_capacity(COOKIE + 4096));
                        for (key, value) in [
                            ("COOKIE", cookie.as_str()),
                            ("CONNECT_URL", connect_url),
                            ("FINGERPRINT", fingerprint),
                            ("RESOLVE", resolve.unwrap_or_default()),
                        ] {
                            raw.extend([key, "='", value, "'\n"]);
                        }
                        // It drops a name that an address does not need. Here that is
                        // a destination nobody asked for.
                        helper::secrets(raw.as_bytes())
                            .is_some_and(|f| resolve.is_none() || f.contains_key("resolve"))
                    }
            }
            Self::OpenVpn {
                spec,
                material,
                username,
                password,
                passphrase,
            } => {
                spec.validate().is_ok()
                    && material.kinds() == spec.needs
                    && username.is_some() == spec.password
                    && password.is_some() == spec.password
                    && username.as_ref().is_none_or(|v| text(v, USERNAME))
                    && password.as_ref().is_none_or(|v| text(v, SECRET))
                    && passphrase.as_ref().is_none_or(|v| {
                        text(v, SECRET)
                            && (material.contains(Material::Key)
                                || material.contains(Material::Pkcs12))
                    })
            }
            Self::Answer { value } => text(value, SECRET),
            Self::Stop { .. } => true,
        }
    }
}

/// Serialised once to count, so that the buffer never moves and leaves no copy behind.
fn encode(message: &impl Serialize) -> io::Result<Zeroizing<Vec<u8>>> {
    struct Count(usize);
    impl Write for Count {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0 += bytes.len();
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut count = Count(0);
    serde_json::to_writer(&mut count, message)?;
    if count.0 > LIMIT {
        return Err(ErrorKind::InvalidInput.into());
    }
    let mut frame = Zeroizing::new(Vec::with_capacity(count.0 + 4));
    frame.extend_from_slice(&(count.0 as u32).to_be_bytes());
    serde_json::to_writer(&mut *frame, message)?;
    Ok(frame)
}
pub(super) async fn write(
    output: &mut (impl AsyncWrite + Unpin),
    message: &impl Serialize,
) -> io::Result<()> {
    let frame = encode(message)?;
    output.write_all(&frame).await?;
    output.flush().await
}

/// The rest of a frame of this length. Errors never contain any of it.
pub(super) async fn body<T: DeserializeOwned>(
    input: &mut (impl AsyncRead + Unpin),
    length: u32,
) -> io::Result<T> {
    let length = length as usize;
    if !(1..=LIMIT).contains(&length) {
        return Err(ErrorKind::InvalidData.into());
    }
    let mut frame = Zeroizing::new(vec![0; length]);
    input.read_exact(&mut frame).await?;
    serde_json::from_slice(&frame).map_err(|_| ErrorKind::InvalidData.into())
}
/// Not safe to cancel.
pub(super) async fn read<T: DeserializeOwned>(
    input: &mut (impl AsyncRead + Unpin),
) -> io::Result<T> {
    let length = input.read_u32().await?;
    body(input, length).await
}
