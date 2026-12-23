"""Exercise both runner paths through the real loopback gateway. Linux only.

Run from the repository root with a built binary. The fixture compiles a small
native stub because rs-termix refuses script wrappers. The only executables on
the server's PATH are these stubs and HOME points at a disposable directory.
"""
import argparse
import http.client
import json
from pathlib import Path
import re
import subprocess
import tempfile
import time

STUB = r'''
use std::{env, fs, io::{self,Read}, thread, time::Duration};
fn main() {
    let args:Vec<_> = env::args().skip(1).collect();
    let exe = env::current_exe().unwrap();
    let claude = exe.ends_with("claude");
    let home = std::path::PathBuf::from(env::var_os("HOME").unwrap());
    let mut text=String::new();
    io::stdin().read_to_string(&mut text).unwrap();
    assert!(!args.contains(&text));
    assert!(env::vars().all(|(key,_)| !key.contains("KEY") && !key.starts_with("RS_TERMIX") && !key.contains("TOKEN")));
    assert!(env::current_dir().unwrap().read_dir().unwrap().next().is_none());
    fs::write(home.join("request"), &text).unwrap();
    if text=="hold" {
        fs::write(home.join("pending"),std::process::id().to_string()).unwrap();
        thread::sleep(Duration::from_secs(25));
    }
    if text=="error" {
        eprintln!("synthetic private diagnostic");
        std::process::exit(2);
    }
    if claude {
        assert!(args.iter().any(|a| a=="--restricted"));
        assert!(args.windows(2).any(|pair| pair == ["--tools", ""]));
        println!(r#"{{"is_error":false,"result":"Claude fixture"}}"#);
    } else {
        assert_eq!(args[0],"exec");
        assert!(args.windows(2).any(|pair| pair == ["--sandbox", "read-only"]));
        assert!(args.iter().any(|a| a=="--ignore-user-config"));
        println!("Codex fixture");
    }
}
'''


def wait_for(predicate):
    for _ in range(150):
        if predicate():
            return
        time.sleep(.03)
    raise AssertionError("Fixture did not reach expected state")


def verify(binary, root):
    home, bin_dir = root / "home", root / "bin"
    home.mkdir()
    bin_dir.mkdir()
    stub = bin_dir / "codex"
    subprocess.run(["rustc", "--edition=2024", "-o", stub, "-"], input=STUB, text=True, check=True)
    (bin_dir / "claude").hardlink_to(stub)
    env = dict(PATH=str(bin_dir), HOME=str(home), OPENAI_API_KEY="private-fixture", ANTHROPIC_API_KEY="private-fixture",
               RS_TERMIX_GITHUB_TOKEN="private-fixture", RS_TERMIX_DEEPSEEK_API_KEY="private-fixture")
    with subprocess.Popen([binary, "--db", root / "fixture.sqlite", "serve", "--port", "0", "--enable-ai-runners"],
                          cwd=home, env=env, stderr=subprocess.PIPE, text=True) as proc:
        try:
            match = re.search(r'127\.0\.0\.1:(\d+)#token=(\S+)', proc.stderr.readline())
            assert match, "Missing gateway startup line"
            headers = {"Content-Type": "application/json", "Authorization": "Bearer " + match[2]}

            def post(provider, message, hold=False):
                conn = http.client.HTTPConnection("127.0.0.1", int(match[1]), timeout=8)
                conn.request("POST", "/api/ai", json.dumps(dict(provider=provider, message=message)), headers)
                if hold:
                    return conn
                response = conn.getresponse()
                body = json.loads(response.read())
                conn.close()
                return response.status, body

            conn = http.client.HTTPConnection("127.0.0.1", int(match[1]), timeout=8)
            conn.request("GET", "/api/runtime", headers=headers)
            info = json.loads(conn.getresponse().read())
            conn.close()
            assert "private-fixture" not in str(info)
            assert {item["id"] for item in info["aiProviders"] if item["enabled"]} == {"codex", "claude", "deepseek"}
            assert not (home / "request").exists()
            prompt = "Review only this text\n--help $HOME €"
            for provider, expected in (("claude", "Claude fixture"), ("codex", "Codex fixture")):
                assert post(provider, prompt) == (200, {"reply": expected})
                assert (home / "request").read_text() == prompt
            code, error = post("codex", "error")
            assert code == 502 and "private diagnostic" not in str(error)
            running = post("claude", "hold", hold=True)
            marker = home / "pending"
            wait_for(lambda: marker.exists() and marker.stat().st_size > 0)
            pid = int(marker.read_text())
            assert post("codex", "must not run")[0] == 429
            assert (home / "request").read_text() == "hold"
            running.close()
            wait_for(lambda: not Path(f"/proc/{pid}").exists())
            assert post("codex", "new request") == (200, {"reply": "Codex fixture"})
            print("CLI routing, isolated environment, prompt-only stdin, error privacy, concurrency, cancellation and reuse passed")
        finally:
            proc.terminate()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(dir=Path("target").resolve(), prefix="test-ai-") as temp:
        verify(args.binary.resolve(strict=True), Path(temp))
