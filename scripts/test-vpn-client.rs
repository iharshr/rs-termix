//! Synthetic OpenConnect: the tunnel for the native-platform integration test, and a scripted
//! `--authenticate` for the tests of `openconnect/login.rs`, which compile this file.
//! No network, driver, keyring, elevated permissions or real credentials.
use std::{
    fs,
    io::{Read, Write},
    path::Path,
};

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--help") => help(),
        Some("--authenticate") => sign_in(&args),
        _ => tunnel(&args),
    }
}

/// Everything for the sign-in lies beside the program, because its environment is cleared and
/// its arguments are under test.
fn folder() -> std::path::PathBuf {
    let program = std::env::current_exe().unwrap();
    program.parent().unwrap().to_owned()
}
fn append(path: &Path, text: &str) {
    let file = fs::OpenOptions::new().create(true).append(true).open(path);
    file.unwrap().write_all(text.as_bytes()).unwrap();
}

/// A file `old` makes it a client without the option that the sign-in needs.
fn help() {
    let folder = folder();
    append(&folder.join("help"), "asked\n");
    println!("      --authenticate              Authenticate only and print login info");
    if !folder.join("old").exists() {
        println!("      --external-browser=BROWSER  Set external browser executable");
    }
    // As the real one does.
    std::process::exit(1);
}

/// Plays `N.script` in the Nth process, and writes `N.args`, `N.env`, `N.input`, `N.pid`, and
/// `N.certificate` and `N.sslkey` with the content of those files.
///
/// The script is what goes to standard error, as in crates/runtime/testdata/openconnect.
/// `{idle}` reads a line, `{wait MS}` waits, `{session}` prints the file `session` and
/// succeeds. At its end the client fails.
fn sign_in(args: &[String]) {
    let folder = folder();
    let number = (1..)
        .find(|n| {
            let file = folder.join(format!("{n}.args"));
            fs::File::create_new(file).is_ok()
        })
        .unwrap();
    let file = |name: &str| folder.join(format!("{number}.{name}"));
    let environment: String = std::env::vars_os()
        .map(|(key, value)| format!("{}={}\n", key.display(), value.display()))
        .collect();
    fs::write(file("env"), environment).unwrap();
    fs::write(file("pid"), std::process::id().to_string()).unwrap();
    for pair in args.windows(2) {
        let name = pair[0].trim_start_matches('-');
        if ["certificate", "sslkey"].contains(&name) {
            fs::write(file(name), fs::read(&pair[1]).unwrap()).unwrap();
        }
    }
    let read = || {
        let mut line = Vec::new();
        let mut byte = [0];
        while !line.ends_with(b"\n") {
            if std::io::stdin().read(&mut byte).unwrap() == 0 {
                std::process::exit(1);
            }
            line.push(byte[0]);
        }
        append(&file("input"), std::str::from_utf8(&line).unwrap());
    };
    if args.iter().any(|arg| arg == "--passwd-on-stdin") {
        read();
    }
    // Last, so that whoever sees the arguments also sees the other files.
    append(&file("args"), &(args.join("\n") + "\n"));
    let script = fs::read_to_string(file("script")).unwrap();
    let mut rest = script.as_str();
    let say = |text: &str| {
        let mut errors = std::io::stderr();
        errors.write_all(text.as_bytes()).unwrap();
        errors.flush().unwrap();
    };
    while let Some((text, after)) = rest.split_once('{') {
        say(text);
        let (order, after) = after.split_once('}').unwrap();
        rest = after;
        match order.split_once(' ').unwrap_or((order, "")) {
            ("idle", _) => read(),
            ("wait", time) => {
                let time = std::time::Duration::from_millis(time.parse().unwrap());
                std::thread::sleep(time);
            }
            ("session", _) => {
                let session = fs::read(folder.join("session")).unwrap();
                std::io::stdout().write_all(&session).unwrap();
                return;
            }
            _ => panic!("unknown order"),
        }
    }
    say(rest);
    std::process::exit(1);
}

fn tunnel(args: &[String]) {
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
