//! Synthetic OpenConnect tunnel for the native-platform integration test.
//! No network, driver, keyring, elevated permissions or real credentials.
use std::io::{Read, Write};

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    assert_eq!(
        args,
        [
            "--non-inter",
            "--cookie-on-stdin",
            "--no-system-trust",
            "--protocol",
            "gp",
            "--servercert",
            "pin-sha256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
            "--resolve",
            "gw.invalid:192.0.2.7",
            "--",
            "https://gw.invalid:443/",
        ]
    );
    assert!(std::env::vars_os().all(|(_, v)| !v.to_string_lossy().contains("test-cookie")));
    let mut input = Vec::new();
    std::io::stdin().take(1024).read_to_end(&mut input).unwrap();
    assert_eq!(input, b"test-cookie\n");
    let mode = std::env::var("SYNTHETIC_VPN_MODE").unwrap();
    if mode == "failed" {
        eprintln!("Configured as 192.0.2.19, with SSL connected");
        std::process::exit(1);
    }
    if mode != "pending" {
        let mut out = std::io::stdout().lock();
        out.write_all(b"Connected to 192.0.2.7:443\r\nConfig")
            .unwrap();
        out.flush().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
        out.write_all(b"ured as 192.0.2.19, with SSL disconnected and ESP established\r\n")
            .unwrap();
        out.flush().unwrap();
    }
    std::thread::sleep(std::time::Duration::from_secs(30));
}
