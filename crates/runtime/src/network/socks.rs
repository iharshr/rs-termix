//! The server side of SOCKS5 (RFC 1928): no authentication and CONNECT only.
//! The listener is on loopback, and names are resolved by the SSH server.
use std::{
    io,
    net::{Ipv4Addr, Ipv6Addr},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    time::timeout,
};

/// For the whole exchange up to the request.
pub(super) const HANDSHAKE: Duration = Duration::from_secs(10);

pub(super) const SUCCEEDED: u8 = 0x00;
pub(super) const FAILED: u8 = 0x01;
pub(super) const REFUSED: u8 = 0x05;
const COMMAND: u8 = 0x07;
const ADDRESS_TYPE: u8 = 0x08;

/// The requested destination. None if the client left, does not speak SOCKS5 or
/// was refused. Nothing after the request is consumed.
pub(super) async fn negotiate(
    client: &mut (impl AsyncRead + AsyncWrite + Unpin),
) -> Option<(String, u16)> {
    match exchange(client).await {
        Ok(Ok(target)) => Some(target),
        Ok(Err(code)) => {
            refuse(client, code).await;
            None
        }
        Err(_) => None,
    }
}

async fn exchange(
    client: &mut (impl AsyncRead + AsyncWrite + Unpin),
) -> io::Result<Result<(String, u16), u8>> {
    let foreign = || io::Error::from(io::ErrorKind::InvalidData);
    // SOCKS4 and HTTP get no answer: they would not understand it.
    if client.read_u8().await? != 5 {
        return Err(foreign());
    }
    let mut methods = vec![0; client.read_u8().await?.into()];
    client.read_exact(&mut methods).await?;
    if !methods.contains(&0) {
        client.write_all(&[5, 0xff]).await?;
        finish(client).await;
        return Err(foreign());
    }
    client.write_all(&[5, 0]).await?;

    let mut request = [0; 4];
    client.read_exact(&mut request).await?;
    let [version, command, _, kind] = request;
    if version != 5 {
        return Err(foreign());
    }
    let host = match kind {
        1 => {
            let mut address = [0; 4];
            client.read_exact(&mut address).await?;
            Ipv4Addr::from(address).to_string()
        }
        3 => {
            let mut name = vec![0; client.read_u8().await?.into()];
            client.read_exact(&mut name).await?;
            // An empty or unprintable name is refused below.
            if name.iter().all(u8::is_ascii_graphic) {
                String::from_utf8(name).unwrap_or_default()
            } else {
                String::new()
            }
        }
        4 => {
            let mut address = [0; 16];
            client.read_exact(&mut address).await?;
            Ipv6Addr::from(address).to_string()
        }
        _ if command != 1 => return Ok(Err(COMMAND)),
        _ => return Ok(Err(ADDRESS_TYPE)),
    };
    let port = client.read_u16().await?;
    // BIND and UDP ASSOCIATE.
    if command != 1 {
        return Ok(Err(COMMAND));
    }
    if host.is_empty() || port == 0 {
        return Ok(Err(FAILED));
    }
    Ok(Ok((host, port)))
}

/// The bound address is unknown to an SSH client, so it is always zero.
pub(super) async fn reply(client: &mut (impl AsyncWrite + Unpin), code: u8) -> io::Result<()> {
    client.write_all(&[5, code, 0, 1, 0, 0, 0, 0, 0, 0]).await
}

pub(super) async fn refuse(client: &mut (impl AsyncRead + AsyncWrite + Unpin), code: u8) {
    if reply(client, code).await.is_ok() {
        finish(client).await;
    }
}

/// Closing a socket with unread input resets it, and the client could lose the
/// reply. Read a little of what is left first, from a client that may never
/// close its side.
async fn finish(client: &mut (impl AsyncRead + AsyncWrite + Unpin)) {
    let _ = client.shutdown().await;
    let (mut rest, mut sink) = (client.take(4096), tokio::io::sink());
    let drain = tokio::io::copy(&mut rest, &mut sink);
    let _ = timeout(Duration::from_secs(2), drain).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The replies to `input` and the destination, with what was left unread.
    async fn talk(input: &[u8]) -> (Vec<u8>, Option<(String, u16)>, Vec<u8>) {
        let (mut client, mut server) = tokio::io::duplex(8192);
        client.write_all(input).await.unwrap();
        client.shutdown().await.unwrap();
        let target = negotiate(&mut server).await;
        let mut rest = vec![];
        if target.is_some() {
            server.read_to_end(&mut rest).await.unwrap();
        }
        drop(server);
        let mut replies = vec![];
        client.read_to_end(&mut replies).await.unwrap();
        (replies, target, rest)
    }
    fn refusal(code: u8) -> Vec<u8> {
        vec![5, 0, 5, code, 0, 1, 0, 0, 0, 0, 0, 0]
    }

    #[tokio::test]
    async fn all_address_types_are_understood_and_early_data_is_kept() {
        let v4 = b"\x05\x01\x00\x05\x01\x00\x01\x7f\x00\x00\x01\x1f\x90early";
        let (replies, target, rest) = talk(v4).await;
        assert_eq!(replies, [5, 0]);
        assert_eq!(target, Some(("127.0.0.1".into(), 8080)));
        assert_eq!(rest, b"early");

        let mut v6 = b"\x05\x02\x02\x00\x05\x01\x00\x04".to_vec();
        v6.extend("2001:db8::1".parse::<Ipv6Addr>().unwrap().octets());
        v6.extend(443_u16.to_be_bytes());
        assert_eq!(talk(&v6).await.1, Some(("2001:db8::1".into(), 443)));

        let name = b"\x05\x01\x00\x05\x01\x00\x03\x0bdb.internal\x00\x50";
        assert_eq!(talk(name).await.1, Some(("db.internal".into(), 80)));

        // The longest name.
        let mut long = b"\x05\x01\x00\x05\x01\x00\x03\xff".to_vec();
        long.extend([b'a'; 255]);
        long.extend([0, 80]);
        assert_eq!(talk(&long).await.1, Some(("a".repeat(255), 80)));
    }

    #[tokio::test]
    async fn unsupported_requests_get_the_matching_reply() {
        for (request, code) in [
            // BIND, UDP ASSOCIATE, and BIND with an unknown address type.
            (&b"\x05\x02\x00\x01\x7f\x00\x00\x01\x00\x50"[..], COMMAND),
            (b"\x05\x03\x00\x01\x00\x00\x00\x00\x00\x00", COMMAND),
            (b"\x05\x02\x00\x09", COMMAND),
            (b"\x05\x01\x00\x02\x7f\x00\x00\x01\x00\x50", ADDRESS_TYPE),
            // No name, a name with a line break, and port 0.
            (b"\x05\x01\x00\x03\x00\x00\x50", FAILED),
            (b"\x05\x01\x00\x03\x03a\nb\x00\x50", FAILED),
            (b"\x05\x01\x00\x01\x7f\x00\x00\x01\x00\x00", FAILED),
        ] {
            let input = [b"\x05\x01\x00", request].concat();
            let (replies, target, _) = talk(&input).await;
            assert_eq!((replies, target), (refusal(code), None), "{request:?}");
        }
    }

    #[tokio::test]
    async fn other_protocols_and_methods_are_turned_away() {
        // Only username and password, and no method at all.
        for greeting in [&b"\x05\x01\x02"[..], b"\x05\x00"] {
            assert_eq!(talk(greeting).await.0, [5, 0xff]);
        }
        for input in [
            &b"\x04\x01\x00\x50\x7f\x00\x00\x01\x00"[..],
            b"GET / HTTP/1.1\r\n\r\n",
            b"",
            b"\x05",
            b"\x05\x05\x00",
        ] {
            let (replies, target, _) = talk(input).await;
            assert_eq!((replies, target), (vec![], None), "{input:?}");
        }
        // Cut off or of another version after the greeting.
        for request in [
            &b""[..],
            b"\x05\x01\x00",
            b"\x05\x01\x00\x01\x7f\x00",
            b"\x05\x01\x00\x03\x09short",
            b"\x04\x01\x00\x01\x7f\x00\x00\x01\x00\x50",
        ] {
            let input = [b"\x05\x01\x00", request].concat();
            let (replies, target, _) = talk(&input).await;
            assert_eq!((replies, target), (vec![5, 0], None), "{request:?}");
        }
    }

    #[tokio::test]
    async fn requests_may_arrive_byte_by_byte() {
        let (mut client, mut server) = tokio::io::duplex(1);
        let task = tokio::spawn(async move { negotiate(&mut server).await });
        client.write_all(b"\x05\x01\x00").await.unwrap();
        let mut answer = [0; 2];
        client.read_exact(&mut answer).await.unwrap();
        assert_eq!(answer, [5, 0]);
        for byte in b"\x05\x01\x00\x03\x04host\x00\x16" {
            client.write_all(&[*byte]).await.unwrap();
            tokio::task::yield_now().await;
        }
        assert_eq!(task.await.unwrap(), Some(("host".into(), 22)));
    }
}
