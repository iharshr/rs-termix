use super::*;
use rs_termix_core::Store;
use tokio::io::duplex;

fn session() -> String {
    "COOKIE='test-cookie'\r\nHOST='192.0.2.7'\r\nCONNECT_URL='https://gw.invalid:443/'\r\nFINGERPRINT='pin-sha256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA='\r\nRESOLVE='gw.invalid:192.0.2.7'\r\n".into()
}

#[test]
fn helper_accepts_only_a_pinned_destination_no_command_or_password() {
    let input = session() + "IGNORED='sensitive'\r\n";
    let packet = encode("gp", input.as_bytes()).unwrap();
    let valid = std::str::from_utf8(&packet).unwrap();
    assert!(!valid.contains("sensitive"));
    let (args, cookie) = arguments(&packet).unwrap();
    assert_eq!(cookie, "test-cookie");
    assert!(!args.join(" ").contains(cookie));
    assert_eq!(&args[args.len() - 2..], ["--", "https://gw.invalid:443/"]);
    assert!(
        args.windows(2)
            .any(|a| a == ["--resolve", "gw.invalid:192.0.2.7"])
    );
    assert!(args.contains(&"--servercert") && args.contains(&"--non-inter"));
    for invalid in [
        valid.replace("gp\n", "--script\n"),
        valid.replace("gw.invalid:192", "other.invalid:192"),
        valid.replace("https:", "http:"),
        valid.replace("test-cookie", "bad\nextra"),
        valid.replace("pin-sha256:", "sha1:"),
        valid.replace("gw.invalid:443", "gw.invalid:443?extra=1"),
        valid.replace("test-cookie", ""),
    ] {
        assert!(arguments(invalid.as_bytes()).is_none());
    }
    assert!(encode("--", input.as_bytes()).is_none());
}

#[tokio::test]
async fn rejects_oversized_or_truncated_frames_and_fake_readiness() {
    for n in [0, 128, u32::MAX] {
        let (mut sender, mut receiver) = duplex(4);
        sender.write_u32(n).await.unwrap();
        drop(sender);
        assert!(receive(&mut receiver).await.is_err());
    }
    for text in [
        "Connected to 192.0.2.1:443",
        "Configured as 0.0.0.0, with SSL",
        "Configured as 127.0.0.1, with SSL connected",
        "Configured as example.invalid, with SSL",
    ] {
        assert!(assigned_ip(text.as_bytes()).is_none());
    }
    assert_eq!(
        assigned_ip(b"Configured as 2001:db8::1/64, with SSL connected"),
        "2001:db8::1".parse().ok()
    );
    assert!(configured(&mut vec![b'a'; 4096].as_slice()).await.is_err());
}

#[tokio::test]
async fn setup_probe_only_acknowledges_the_service() -> Result<()> {
    let (mut sender, mut receiver) = duplex(8);
    sender.write_u32(PROBE).await?;
    assert!(receive(&mut receiver).await?.is_none());
    assert_eq!(sender.read_u8().await?, READY);
    Ok(())
}

async fn fixture() -> Result<(tempfile::TempDir, Login, Secret)> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("test.db");
    let store = Store::open(&path).await?;
    let profile = store
        .save_network_profile(
            None,
            serde_json::from_value(serde_json::json!({
                "name":"VPN fixture", "kind":"openconnect", "username":"tester",
                "protocol":"gp", "gateway":"portal.invalid"
            }))?,
        )
        .await?;
    let login = Login {
        db: path.into(),
        store,
        profile,
        password: None,
        remember: true,
    };
    let saved = Secret {
        password: Some("test-password".into()),
        pins: Default::default(),
        dirty: true,
        previous: None,
    };
    Ok((dir, login, saved))
}

#[tokio::test]
async fn login_commits_only_on_activation_and_disconnect_needs_ack() -> Result<()> {
    for mode in ["success", "refused", "cancel", "lost", "unconfirmed"] {
        let (_dir, login, secret) = fixture().await?;
        let store = login.store.clone();
        let (mut helper, client) = duplex(1024);
        let (stop, cancel) = oneshot::channel();
        let (tx, mut status) = watch::channel(Status::Starting);
        let request = encode("gp", session().as_bytes()).unwrap();
        let worker =
            tokio::spawn(
                async move { run_session(client, request, login, secret, &tx, cancel).await },
            );
        let body = receive(&mut helper).await?.expect("tunnel request");
        assert_eq!(arguments(&body).unwrap().1, "test-cookie");
        assert!(store.vpn_logins().await?.is_empty());
        if mode == "refused" {
            helper.write_u8(FAILED).await?;
            assert_eq!(worker.await?, Err(ACTIVATE));
            assert!(store.vpn_logins().await?.is_empty());
            continue;
        }
        if mode != "cancel" {
            helper.write_u8(UP).await?;
            status.changed().await?;
            assert!(matches!(*status.borrow(), Status::Running));
            assert_eq!(store.vpn_logins().await?.len(), 1);
        }
        if mode == "lost" {
            drop(helper);
            assert_eq!(worker.await?, Err(LOST));
            continue;
        }
        stop.send(()).unwrap();
        assert_eq!(helper.read_u8().await?, STOP);
        helper
            .write_u8(if mode == "unconfirmed" { FAILED } else { DOWN })
            .await?;
        assert_eq!(
            worker.await?,
            if mode == "unconfirmed" {
                Err(CLEANUP)
            } else {
                Ok(())
            }
        );
        assert_eq!(store.vpn_logins().await?.is_empty(), mode == "cancel");
    }
    Ok(())
}

#[tokio::test]
#[ignore = "Requires scripts/test-vpn-client.rs built into an isolated test directory"]
async fn native_vpn_process_roundtrip() -> Result<()> {
    for mode in ["success", "eof", "failed", "pending"] {
        let mut cmd = Command::new(std::env::var_os("RS_TERMIX_TEST_VPN_CLIENT").expect("fixture"));
        cmd.env_clear().env("SYNTHETIC_VPN_MODE", mode);
        #[cfg(windows)]
        cmd.env("SystemRoot", std::env::var_os("SystemRoot").unwrap());
        let packet = encode("gp", session().as_bytes()).unwrap();
        let child = spawn_tunnel(cmd, &packet).await?;
        let (mut client, helper) = duplex(128);
        let worker = tokio::spawn(async move {
            monitor(
                helper,
                child,
                |ip| ip.to_string() == "192.0.2.19",
                async |child: &mut Child| child.kill().await.is_ok(),
            )
            .await
        });
        if mode == "pending" {
            client.write_u8(STOP).await?;
            assert_eq!(client.read_u8().await?, DOWN);
        } else if mode == "failed" {
            assert_eq!(client.read_u8().await?, FAILED);
        } else {
            assert_eq!(client.read_u8().await?, UP);
            if mode == "eof" {
                drop(client);
            } else {
                client.write_u8(STOP).await?;
                assert_eq!(client.read_u8().await?, DOWN);
            }
        }
        timeout(Duration::from_secs(3), worker).await???;
    }
    Ok(())
}
