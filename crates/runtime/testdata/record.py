#!/usr/bin/env python3
"""Records testdata/openconnect/VERSION/CASE.txt from real clients in the VPN lab.

Run from anywhere: python3 -B testdata/record.py [bookworm] [trixie] [fedora]

Uses the containers of scripts/test-vpn-lab.py: synthetic accounts, a network
without a way out. `openconnect --authenticate` runs in the client container only
and opens no tunnel. A file is the client's stderr, byte for byte. "{idle}" marks
where it stayed silent for 300 ms with an unfinished line, that is, where it asked,
or where it stopped after a complete line that ends in ":".
Answers are not in the files, with one exception: the client repeats an answer to a
choice that it does not know (`Auth choice "..." not available`). So answer a choice
only with something that may be read.

An older version keeps a file only if its lines differ from the newest version's,
apart from what changes with every run: addresses, ciphers, times, pins and tokens.
The others are removed at the end.

The "form-" cases talk to a server of this script on the client's own loopback
address, because no lab server sends such forms.
"""
import base64
import importlib.util
import json
from pathlib import Path
import re
import sys

HERE = Path(__file__).resolve().parent


def lab_script():
    for folder in HERE.parents:
        path = folder / "scripts/test-vpn-lab.py"
        if path.is_file():
            spec = importlib.util.spec_from_file_location("vpn_lab", path)
            module = importlib.util.module_from_spec(spec)
            spec.loader.exec_module(module)
            return module
    sys.exit("scripts/test-vpn-lab.py was not found")


LAB = lab_script()

# Runs in the client container.
CLIENT = r'''
import base64, http.server, json, os, re, selectors, ssl, subprocess, sys, threading, time, urllib.request
sys.path.insert(0, "/lab")
from lab import SHARE, account, one_time_code
IP = os.environ["LAB_PREFIX"] + ".10"
A = account()
CA = ["--cafile", f"{SHARE}/ca.crt"]
USER = ["--user", A["user"]]
STDIN = ["--passwd-on-stdin"]
KEY = ["-c", f"{SHARE}/client.crt", "-k", f"{SHARE}/client-encrypted.key"]
P12 = ["-c", f"{SHARE}/client.p12"]
PW = A["password"]
PORTS = {"gp": 4501, "fortinet": 4502, "f5": 4503, "nc": 4504}


def code():
    # Not at the end of a step, and not one that was used before.
    time.sleep(30 - time.time() % 30 + 1)
    return one_time_code(A["totp"])


def configure(protocol, form):
    context = ssl._create_unverified_context()
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}), urllib.request.HTTPSHandler(context=context))
    opener.open(f"https://vpn-fakes:{PORTS[protocol]}/CONFIGURE", form.encode(), timeout=5).close()


def record(args, answers):
    client = subprocess.Popen(["openconnect", "--authenticate", "--external-browser=/nonexistent", *args],
                              stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE,
                              env={"LC_ALL": "C", "PATH": "/usr/bin:/usr/sbin:/bin"})
    answers, out, line, quiet = list(answers), b"", b"", 0

    def send(answer):
        client.stdin.write((answer() if callable(answer) else answer).encode() + b"\n")
        client.stdin.flush()

    if "--passwd-on-stdin" in args:
        send(answers.pop(0))
    os.set_blocking(client.stderr.fileno(), False)
    selector = selectors.DefaultSelector()
    selector.register(client.stderr, selectors.EVENT_READ)
    while True:
        if selector.select(0.3):
            data = client.stderr.read()
            if not data:
                break
            out, line, quiet = out + data, (line + data).rsplit(b"\n", 1)[-1], 0
        elif line:
            out, line = out + b"{idle}", b""
            if not answers:
                break
            send(answers.pop(0))
        else:
            quiet += 1
            if quiet > 5:  # after a refused browser it waits for ever
                if out.endswith(b":\n"):  # a label with a line break of its own
                    out += b"{idle}"
                break
    client.kill()
    client.wait()
    return out


class Form(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    fields = ""

    def do_POST(self):
        self.rfile.read(int(self.headers.get("Content-Length", 0)))
        body = ('<?xml version="1.0" encoding="UTF-8"?><config-auth client="vpn" type="auth-request"><auth id="main">'
                f'<message>Hello</message><form method="post" action="/auth">{Form.fields}</form></auth></config-auth>').encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/xml")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):
        pass


def form(fields, answers=()):
    Form.fields = fields
    return record([*CA, "--resolve=vpn-server:127.0.0.1", "--", "vpn-server:4460"], answers)


def groups(*options):
    return ('<select name="group_list" label="GROUP:">' + "".join(f"<option>{o}</option>" for o in options)
            + '</select><input type="text" name="username" label="Username:"/>')


server = http.server.ThreadingHTTPServer(("127.0.0.1", 4460), Form)
tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
tls.load_cert_chain("/run/lab/private/server.crt", "/run/lab/private/server.key")
server.socket = tls.wrap_socket(server.socket, server_side=True)
threading.Thread(target=server.serve_forever, daemon=True).start()


def oc(port, *args, host="vpn-server"):
    return [*args, "--", f"{host}:{port}"]


def fake(protocol, form, answers, *more):
    configure(protocol, form)
    return record([*CA, *USER, *more, f"--protocol={protocol}", "--", f"https://vpn-fakes:{PORTS[protocol]}"], answers)


CASES = {
    "password": lambda: record(oc(4431, *CA, *USER, *STDIN), [PW]),
    "wrong-password": lambda: record(oc(4431, *CA, *USER, *STDIN), ["wrong"]),
    "wrong-password-typed": lambda: record(oc(4431, *CA, *USER), ["wrong"]),
    "no-username": lambda: record(oc(4431, *CA), [A["user"], PW]),
    "one-time-code": lambda: record(oc(4432, *CA, *USER, *STDIN), [PW, code]),
    "one-time-code-wrong": lambda: record(oc(4432, *CA, *USER, *STDIN), [PW, "000000"]),
    "group-select": lambda: record(oc(4433, *CA, *USER), ["admins", PW]),
    "group-saved": lambda: record(oc(4433, *CA, *USER, *STDIN, "--authgroup", "admins"), [PW]),
    "group-unknown": lambda: record(oc(4433, *CA, *USER, *STDIN, "--authgroup", "nope"), [PW]),
    "no-certificate": lambda: record(oc(4434, *CA), []),
    "no-certificate-password": lambda: record(oc(4435, *CA, *USER, *STDIN), [PW]),
    "pem-passphrase": lambda: record(oc(4434, *CA, *KEY), ["wrong", A["keyPassphrase"]]),
    "pkcs12-passphrase": lambda: record(oc(4434, *CA, *P12), ["wrong", A["p12Passphrase"]]),
    "banner": lambda: record(oc(4437, *CA), [A["user"], PW]),
    "certificate-issuer": lambda: record(oc(4431, *USER), ["yes", PW]),
    "certificate-name": lambda: record(oc(4431, *CA, *USER, host=IP), ["yes", PW]),
    "certificate-refused": lambda: record(oc(4431, *USER), ["no"]),
    "browser": lambda: record(oc(4450, *CA, *USER), []),
    "gp-saml-redirect": lambda: fake("gp", "portal_saml=REDIRECT", [PW], *STDIN),
    "gp-one-gateway": lambda: fake("gp", "", [PW], *STDIN),
    "gp-gateways": lambda: fake("gp", "gateways=foo,bar,baz", [PW, "bar"], *STDIN),
    "gp-challenge": lambda: fake("gp", "gw_2fa=xml", [PW], *STDIN),
    "gp-pipe-in-gateway": lambda: fake("gp", "gateways=Main|Backup,Office", [PW, "Main"], *STDIN),
    "fortinet-code": lambda: fake("fortinet", "want_2fa=1&type_2fa=tokeninfo", [PW], *STDIN),
    "fortinet-code-html": lambda: fake("fortinet", "want_2fa=1&type_2fa=html", [PW], *STDIN),
    "f5-domains": lambda: fake("f5", "domains=foo,bar,baz", [PW], *STDIN),
    "nc-realms": lambda: fake("nc", "realms=foo,bar,baz", [PW], *STDIN),
    "nc-token": lambda: fake("nc", "token_form=frmTotpToken", [PW], *STDIN),
    # The key is asked for once, although the client connects again and to a second host.
    "gp-key-passphrase": lambda: fake("gp", "", [A["keyPassphrase"], PW], *KEY),
    # With --passwd-on-stdin the client tries the password as the passphrase first.
    "nc-key-passphrase-stdin": lambda: fake("nc", "token_form=frmTotpToken", [PW, A["p12Passphrase"], PW], *STDIN, *P12),
    "form-list-newline": lambda: form(groups("Staff", "Ad&#10;mins")),
    "form-list-pretty": lambda: form(groups("\n  Staff\n", "\n  Admins\n")),
    "form-list-newline-brackets": lambda: form(groups("Staff", "Ad&#10;x [y")),
    "form-list-non-ascii": lambda: form(groups("B\u00fcro", "b"), ["B?ro"]),
    "form-list-two-brackets": lambda: form(groups("a] [x", "b"), ["x"]),
    "form-key-label": lambda: form(
        '<input type="text" name="username" label="Username:"/>'
        '<input type="password" name="password" label="Enter PEM pass phrase:"/>', ["alice"]),
    "form-label-newline": lambda: form('<input type="password" name="password" label="Password:&#10;"/>'),
}
version = subprocess.run(["openconnect", "--version"], capture_output=True, text=True).stdout
found = {}
for name, case in CASES.items():
    try:
        found[name] = base64.b64encode(case()).decode()
    except Exception as error:
        print(f"{name}: {error!r}", file=sys.stderr)
print(json.dumps({"version": re.search(r"v(\d+\.\d+)", version)[1], "cases": found}))
'''


class Recorder(LAB.Lab):
    """Removes exactly the containers it started, by their ids."""

    def __init__(self, *args):
        super().__init__(*args)
        self.started = []

    def run(self, *args, **options):
        done = super().run(*args, **options)
        if args[0] == "run":
            self.started.append(done[1].decode().strip())
        return done

    def down(self):
        for container in self.started:
            self.run("rm", "-f", "-t", 0, container, ok=False)
        if self.prefix:
            self.run("network", "rm", self.network, ok=False)


def said(path):
    changing = r"198\.18\.\d+|with ciphersuite .*|expires soon at: .*|pin-sha256:\S+|token=\w+"
    return re.sub(changing, "", path.read_text())


def prune(folder):
    versions = sorted((f for f in folder.iterdir() if f.name[0].isdigit()),
                      key=lambda f: [int(n) for n in f.name.split(".")])
    for version in versions[:-1]:
        for path in version.iterdir():
            newest = versions[-1] / path.name
            if newest.is_file() and said(newest) == said(path):
                path.unlink()


def main():
    for name in sys.argv[1:] or list(LAB.CLIENTS):
        lab = Recorder("podman", name, False)
        try:
            lab.up()
            lab.copy("private/server.crt", lab.client)
            lab.copy("private/server.key", lab.client)
            _, out, errors = lab.run("exec", "-i", lab.client, "python3", "-B", "-", data=CLIENT.encode(), seconds=400)
        finally:
            lab.down()
        if errors:
            print(errors, file=sys.stderr)
        result = json.loads(out)
        folder = HERE / "openconnect" / result["version"]
        folder.mkdir(parents=True, exist_ok=True)
        for case, data in result["cases"].items():
            (folder / f"{case}.txt").write_bytes(base64.b64decode(data))
        print(f"{result['version']}: {len(result['cases'])} recorded")
    prune(HERE / "openconnect")


if __name__ == "__main__":
    main()
