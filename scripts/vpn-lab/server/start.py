#!/usr/bin/env python3
"""Everything the lab's server container runs. Usage: start.py

Creates throwaway certificates and accounts for this run, starts seven ocserv
and eight OpenVPN instances, a web and DNS server on the "internal" address,
a fake gateway that demands a browser sign-in, and a control server with which
the client pauses or restarts a VPN server, ends a session or reads a log. Writes /run/lab/ready with "ok"
or the reason of the failure. /run/lab/share is what the client may have.
Lab only: nothing here is a recommended server configuration.
"""
import http.server
import json
import os
from pathlib import Path
import secrets
import signal
import socket
import ssl
import struct
import subprocess
import sys
import threading
import time
import urllib.parse

LAB = Path("/run/lab")
SHARE, PRIVATE, LOGS = LAB / "share", LAB / "private", LAB / "log"
OCSERV, OPENVPN = LAB / "ocserv", LAB / "openvpn"
# INTERNAL answers only through a tunnel. OUTSIDE (TEST-NET-3) stands for the
# internet: it always answers, and says whether the request used the tunnel.
INTERNAL, OUTSIDE = "10.66.0.1", "203.0.113.1"
DOMAIN = b"\x03lab\x08internal\x00"


def run(*args, data=None):
    done = subprocess.run(args, input=data, capture_output=True, timeout=60)
    if done.returncode:
        raise RuntimeError(f"{args[0]} failed: {done.stderr.decode(errors='replace')[-500:]}")
    return done.stdout


def write(path, text):
    path.write_text(text)
    return path


# --- network ---------------------------------------------------------------


def network():
    """Be the clients' default gateway (.254) without leaking the internal side.

    Without the rules the server would answer 10.66.0.1 on eth0, because the
    address is local to it, and every test would pass without a tunnel.
    """
    run("ip", "addr", "add", f"{os.environ['LAB_PREFIX']}.254/24", "dev", "eth0")
    run("ip", "addr", "add", f"{INTERNAL}/32", "dev", "lo")
    run("ip", "addr", "add", f"{OUTSIDE}/32", "dev", "lo")
    # The local table is consulted first by default; make room before it.
    run("ip", "rule", "add", "pref", "2", "lookup", "local")
    run("ip", "rule", "del", "pref", "0")
    for net in ("10.66.0.0/24", "10.71.0.0/16", "10.72.0.0/16"):
        run("ip", "rule", "add", "pref", "1", "iif", "eth0", "to", net, "prohibit")


class Web(http.server.BaseHTTPRequestHandler):
    """Says which address it was reached on and from."""

    def do_GET(self):
        body = json.dumps({"lab": "rs-termix", "to": self.connection.getsockname()[0],
                           "from": self.client_address[0]}).encode()
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):
        pass


def dns():
    """Answers A queries below lab.internal, on the internal address only."""
    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    sock.bind((INTERNAL, 53))
    while True:
        query, peer = sock.recvfrom(512)
        end = query.find(b"\0", 12) + 5
        if end < 17 or len(query) < end:
            continue
        inside = query[12:end - 4].lower().endswith(DOMAIN)
        found = inside and query[end - 4:end - 2] == b"\0\1"
        reply = query[:2] + (b"\x85\x80" if inside else b"\x85\x83") + b"\0\1"
        reply += struct.pack(">HHH", found, 0, 0) + query[12:end]
        if found:
            reply += b"\xc0\x0c\0\1\0\1\0\0\0\x05\0\4" + socket.inet_aton(INTERNAL)
        sock.sendto(reply, peer)


# --- a gateway that wants a browser ----------------------------------------

SSO = """<?xml version="1.0" encoding="UTF-8"?>
<config-auth client="vpn" type="auth-request" aggregate-auth-version="2">
<opaque is-for="sg"><tunnel-group>T</tunnel-group><config-hash>1</config-hash></opaque>
<auth id="main"><title>Login</title><message>Please complete the sign-in in the browser.</message><banner></banner>
<sso-v2-login>https://vpn-server:4450/login</sso-v2-login>
<sso-v2-login-final>https://vpn-server:4450/final</sso-v2-login-final>
<sso-v2-logout>https://vpn-server:4450/logout</sso-v2-logout>
<sso-v2-logout-final>https://vpn-server:4450/logout-final</sso-v2-logout-final>
<sso-v2-token-cookie-name>acSamlv2Token</sso-v2-token-cookie-name>
<sso-v2-error-cookie-name>acSamlv2Error</sso-v2-error-cookie-name>
<sso-v2-browser-mode>external</sso-v2-browser-mode>
<form><input type="sso" name="sso-token"></input></form></auth></config-auth>""".encode()


class Sso(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def answer(self):
        self.rfile.read(min(int(self.headers.get("Content-Length") or 0), 65536))
        self.send_response(200)
        self.send_header("Content-Type", "text/xml")
        self.send_header("Content-Length", str(len(SSO)))
        self.end_headers()
        self.wfile.write(SSO)

    do_GET = do_POST = answer

    def log_message(self, *args):
        pass


def serve(address, handler, tls=False):
    server = http.server.ThreadingHTTPServer(address, handler)
    if tls:
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(PRIVATE / "server.crt", PRIVATE / "server.key")
        server.socket = context.wrap_socket(server.socket, server_side=True)
    threading.Thread(target=server.serve_forever, daemon=True).start()


# --- certificates and accounts ---------------------------------------------


def accounts():
    made = {
        "user": "alice", "password": secrets.token_hex(8), "totp": secrets.token_hex(20),
        "nonAsciiUser": "bjorn", "nonAsciiPassword": "pässwörd-" + secrets.token_hex(4),
        "code": f"{secrets.randbelow(10**6):06}",
        "keyPassphrase": secrets.token_hex(8), "p12Passphrase": secrets.token_hex(8),
    }
    write(SHARE / "accounts.json", json.dumps(made))
    return made


def certificates(account):
    ca, ca_key = SHARE / "ca.crt", PRIVATE / "ca.key"
    run("openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-subj", "/CN=rs-termix lab CA",
        "-days", "2", "-keyout", ca_key, "-out", ca,
        "-addext", "basicConstraints=critical,CA:TRUE", "-addext", "keyUsage=critical,keyCertSign,cRLSign")

    def leaf(folder, name, subject, usage):
        request, extensions = PRIVATE / f"{name}.csr", PRIVATE / f"{name}.ext"
        run("openssl", "req", "-newkey", "rsa:2048", "-nodes", "-subj", subject,
            "-keyout", folder / f"{name}.key", "-out", request)
        write(extensions, "basicConstraints=CA:FALSE\n"
                          f"keyUsage=digitalSignature,keyEncipherment\n{usage}\n")
        run("openssl", "x509", "-req", "-in", request, "-CA", ca, "-CAkey", ca_key,
            "-set_serial", str(secrets.randbits(64)), "-days", "2",
            "-extfile", extensions, "-out", folder / f"{name}.crt")

    leaf(PRIVATE, "server", "/CN=vpn-server",
         "extendedKeyUsage=serverAuth\nsubjectAltName=DNS:vpn-server,DNS:vpn-fakes,"
         f"IP:{os.environ['LAB_PREFIX']}.30")
    leaf(SHARE, "client", "/CN=alice/UID=alice", "extendedKeyUsage=clientAuth")
    key = SHARE / "client.key"
    run("openssl", "pkey", "-in", key, "-aes256", "-passout", "stdin", "-out",
        SHARE / "client-encrypted.key", data=account["keyPassphrase"].encode())
    run("openssl", "pkcs12", "-export", "-in", SHARE / "client.crt", "-inkey", key,
        "-passout", "stdin", "-out", SHARE / "client.p12", data=account["p12Passphrase"].encode())
    run("openvpn", "--genkey", "secret", SHARE / "tls-crypt.key")
    run("openvpn", "--genkey", "tls-crypt-v2-server", PRIVATE / "tls-crypt-v2.key")
    run("openvpn", "--tls-crypt-v2", PRIVATE / "tls-crypt-v2.key",
        "--genkey", "tls-crypt-v2-client", SHARE / "tls-crypt-v2-client.key")


# --- servers ---------------------------------------------------------------

PROCESSES = {}
COMMANDS = {}


def spawn(name, *args):
    COMMANDS[name] = args
    # A group of its own, so that a whole server can be paused or ended.
    with open(LOGS / f"{name}.log", "ab") as log:
        PROCESSES[name] = subprocess.Popen(args, stdin=subprocess.DEVNULL, stdout=log,
                                           stderr=subprocess.STDOUT, start_new_session=True)


def tree(name):
    """The server's process and all its children: ocserv's may leave the group."""
    found = [PROCESSES[name].pid]
    for parent in found:
        for children in Path(f"/proc/{parent}/task").glob("*/children"):
            try:
                found += map(int, children.read_text().split())
            except OSError:
                pass
    return found


def deliver(pids, number):
    for pid in pids:
        try:
            os.kill(pid, number)
        except ProcessLookupError:
            pass


def pause(name, seconds):
    pids = tree(name)
    deliver(pids, signal.SIGSTOP)
    threading.Timer(seconds, deliver, (pids, signal.SIGCONT)).start()
    return f"paused {len(pids)} processes for {seconds} s"


def restart(name, down=1):
    log = LOGS / f"{name}.log"
    started = log.read_text(errors="replace").count("Initialization Sequence Completed")
    deliver(tree(name), signal.SIGKILL)
    PROCESSES[name].wait()
    time.sleep(down)
    spawn(name, *COMMANDS[name])
    end = time.monotonic() + 20
    while time.monotonic() < end:
        if name.startswith("openvpn"):
            if log.read_text(errors="replace").count("Initialization Sequence Completed") > started:
                return "restarted"
        else:
            port = next(line.split("=")[1] for line in Path(COMMANDS[name][2]).read_text().splitlines()
                        if line.startswith("tcp-port"))
            try:
                socket.create_connection(("127.0.0.1", int(port)), 1).close()
                return "restarted"
            except OSError:
                pass
        if PROCESSES[name].poll() is not None:
            raise RuntimeError("it ended again")
        time.sleep(.1)
    raise RuntimeError("not ready again")


def kick(name, user):
    """Ends the session of the user, as an administrator would."""
    kind, mode = name.split("-", 1)
    if kind == "ocserv":
        return run("occtl", "-s", OCSERV / f"{mode}.occtl", "disconnect", "user", user).decode()
    with socket.socket(socket.AF_UNIX) as management:
        management.settimeout(5)
        management.connect(str(OPENVPN / f"{mode}.mgmt"))
        management.sendall(f"kill {user}\n".encode())
        reply = b""
        while b"SUCCESS:" not in reply and b"ERROR:" not in reply:
            part = management.recv(4096)
            if not part:
                break
            reply += part
    if b"SUCCESS:" not in reply:
        raise RuntimeError(reply.decode(errors="replace")[-200:])
    return reply.decode(errors="replace").strip().splitlines()[-1]


class Control(http.server.BaseHTTPRequestHandler):
    """GET /ACTION?name=SERVER for the client's cases. Lab only."""

    def do_GET(self):
        url = urllib.parse.urlsplit(self.path)
        query = dict(urllib.parse.parse_qsl(url.query))
        try:
            name = query["name"]
            if name not in PROCESSES:
                raise RuntimeError("no such server")
            if url.path == "/log":
                reply = (LOGS / f"{name}.log").read_text(errors="replace")
            elif url.path == "/pause":
                reply = pause(name, float(query["seconds"]))
            elif url.path == "/restart":
                reply = restart(name, float(query.get("down", 1)))
            else:
                reply = {"/kick": kick}[url.path](name, query["user"])
            status = 200
        except Exception as error:  # the case shows it
            status, reply = 500, f"{type(error).__name__}: {error}"
        body = reply.encode()
        self.send_response(status)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):
        pass


def ocserv(account):
    def password(path, user, value, *groups):
        run("ocpasswd", "-c", path, *groups, user, data=f"{value}\n{value}\n".encode())

    users, grouped, codes = OCSERV / "users", OCSERV / "users-groups", OCSERV / "codes"
    password(users, account["user"], account["password"])
    password(users, account["nonAsciiUser"], account["nonAsciiPassword"])
    password(grouped, account["user"], account["password"], "-g", "staff,admins")
    write(codes, f"HOTP/T30 {account['user']} - {account['totp']}\n")
    groups = OCSERV / "groups"
    groups.mkdir()
    for name in ("staff", "admins"):
        write(groups / name, "")
    split = "route = 10.66.0.0/24"
    plain = f'auth = "plain[passwd={users}]"'
    modes = {
        # port, auth, extra; the tunnel network is 10.71.(port - 4430).0/24
        "password": (4431, plain, split),
        "one-time-code": (4432, f'auth = "plain[passwd={users},otp={codes}]"', split),
        "group": (4433, f'auth = "plain[passwd={grouped}]"',
                  f"{split}\nselect-group = staff[Staff network]\nselect-group = admins\n"
                  f"auto-select-group = false\nconfig-per-group = {groups}/"),
        "certificate": (4434, 'auth = "certificate"', split),
        "certificate-password": (4435, f'auth = "certificate"\n{plain}', split),
        "full-tunnel": (4436, plain, "route = default"),
        "banner": (4437, plain, f'{split}\nbanner = "Welcome to the lab"\n'
                                'pre-login-banner = "Authorised users only"'),
    }
    for name, (port, auth, extra) in modes.items():
        base = OCSERV / name
        # max-ban-score 0: the wrong-password cases must not lock the client out.
        config = write(Path(f"{base}.conf"), f"""tcp-port = {port}
udp-port = {port}
run-as-user = nobody
run-as-group = daemon
socket-file = {base}.sock
occtl-socket-file = {base}.occtl
use-occtl = true
pid-file = {base}.pid
isolate-workers = true
server-cert = {PRIVATE}/server.crt
server-key = {PRIVATE}/server.key
ca-cert = {SHARE}/ca.crt
max-clients = 8
max-same-clients = 4
keepalive = 30
dpd = 5
mobile-dpd = 30
try-mtu-discovery = false
cert-user-oid = 0.9.2342.19200300.100.1.1
tls-priorities = "NORMAL:%SERVER_PRECEDENCE"
auth-timeout = 60
min-reauth-time = 0
max-ban-score = 0
cookie-timeout = 300
persistent-cookies = false
deny-roaming = false
rekey-time = 172800
device = oc{port}
predictable-ips = true
cisco-client-compat = true
dtls-legacy = true
ipv4-network = 10.71.{port - 4430}.0/24
dns = {INTERNAL}
split-dns = lab.internal
{auth}
{extra}
""")
        spawn(f"ocserv-{name}", "ocserv", "-c", config, "-f", "-d", "2")
    return [port for port, _, _ in modes.values()]


VERIFY = '''"""Password check for OpenVPN: verify.py plain|static|dynamic FILE. Never logs a secret."""
import base64, hashlib, hmac, json, os, struct, sys, time
kind, path = sys.argv[1:]
user, password = open(path).read().split("\\n")[:2]
account = json.load(open("/run/lab/share/accounts.json"))
code = None
if password.startswith("SCRV1:"):
    password, code = (base64.b64decode(part).decode() for part in password.split(":")[1:3])
if user != account["user"]:
    sys.exit(1)
if kind == "dynamic":
    if password == "CRV1::state42::" + account["code"]:
        sys.exit(0)
    if password == account["password"]:
        with open(os.environ["auth_failed_reason_file"], "w") as reason:
            reason.write("CRV1:R,E:state42:" + base64.b64encode(user.encode()).decode()
                         + ":Enter the code we sent you")
    sys.exit(1)
if password != account["password"]:
    sys.exit(1)
if kind == "static":
    # One step either way: the code was computed before the TLS handshake.
    now, codes = int(time.time()) // 30, []
    for step in (now - 1, now, now + 1):
        digest = hmac.new(bytes.fromhex(account["totp"]), struct.pack(">Q", step), hashlib.sha1).digest()
        at = digest[-1] & 15
        codes.append("%06d" % ((struct.unpack(">I", digest[at:at + 4])[0] & 0x7FFFFFFF) % 10**6))
    sys.exit(0 if code in codes else 1)
'''


def openvpn():
    verify = write(OPENVPN / "verify.py", VERIFY)

    def ask(kind):
        # Through python3: /run/lab is a tmpfs, which docker mounts noexec by default.
        return f'script-security 2\nauth-user-pass-verify "/usr/bin/python3 {verify} {kind}" via-file\n'

    crypt = f"tls-crypt {SHARE}/tls-crypt.key\n"
    modes = {
        # port, protocol, server lines; the tunnel network is 10.72.(port - 1190).0/24
        "certificate": (1194, "udp", ""),
        "password": (1195, "udp", ask("plain")),
        "tls-crypt": (1196, "udp", crypt),
        "static-challenge": (1197, "udp", ask("static")),
        "tcp": (1198, "tcp", ask("plain") + crypt),
        "full-tunnel": (1199, "udp", 'push "redirect-gateway def1"\n'),
        "dynamic-challenge": (1200, "udp", ask("dynamic")),
        "tls-crypt-v2": (1201, "udp", f"tls-crypt-v2 {PRIVATE}/tls-crypt-v2.key\n"),
    }
    for name, (port, protocol, extra) in modes.items():
        # disable-dco: the lab never uses the kernel's data channel offload. The
        # lookup alone makes the HOST kernel load a module, and using it fails in
        # a user namespace (see client/lab.py).
        config = write(OPENVPN / f"{name}.conf", f"""dev ov{port}
dev-type tun
proto {"tcp-server" if protocol == "tcp" else protocol}
port {port}
server 10.72.{port - 1190}.0 255.255.255.0
topology subnet
disable-dco
management {OPENVPN}/{name}.mgmt unix
ca {SHARE}/ca.crt
cert {PRIVATE}/server.crt
key {PRIVATE}/server.key
dh none
keepalive 2 8
verb 3
push "route 10.66.0.0 255.255.255.0"
push "dhcp-option DNS {INTERNAL}"
push "dhcp-option DOMAIN lab.internal"
{extra}""")
        spawn(f"openvpn-{name}", "openvpn", "--cd", OPENVPN, "--config", config)
    return modes


def profiles():
    """Single-file .ovpn profiles with inline keys, as a provider would send them."""
    folder = SHARE / "profiles"
    folder.mkdir()

    def make(name, port, *lines, protocol="udp", key="client.key", wrap=None):
        text = ["client", "dev tun", f"proto {protocol}", f"remote vpn-server {port}", "nobind",
                "persist-tun", "remote-cert-tls server", "verb 3", *lines]
        blocks = [("ca", "ca.crt"), ("cert", "client.crt"), ("key", key)]
        if wrap:
            blocks.append(wrap)
        for tag, file in blocks:
            text += [f"<{tag}>", (SHARE / file).read_text().strip(), f"</{tag}>"]
        write(folder / f"{name}.ovpn", "\n".join(text) + "\n")

    crypt = ("tls-crypt", "tls-crypt.key")
    make("certificate", 1194)
    make("encrypted-key", 1194, key="client-encrypted.key")
    make("password", 1195, "auth-user-pass")
    make("tls-crypt", 1196, wrap=crypt)
    make("static-challenge", 1197, "auth-user-pass", 'static-challenge "Enter your one-time code" 1')
    make("tcp", 1198, "auth-user-pass", protocol="tcp-client", wrap=crypt)
    make("full-tunnel", 1199)
    make("dynamic-challenge", 1200, "auth-user-pass")
    make("tls-crypt-v2", 1201, wrap=("tls-crypt-v2", "tls-crypt-v2-client.key"))


def wait_ready(ports, modes):
    deadline = time.monotonic() + 30
    waiting = {f"openvpn-{name}" for name in modes}
    while True:
        for name, process in PROCESSES.items():
            if process.poll() is not None:
                log = (LOGS / f"{name}.log").read_text(errors="replace")[-800:]
                raise RuntimeError(f"{name} exited with {process.returncode}: {log}")
        waiting = {name for name in waiting if "Initialization Sequence Completed"
                   not in (LOGS / f"{name}.log").read_text(errors="replace")}
        closed = []
        for port in ports:
            try:
                socket.create_connection(("127.0.0.1", port), 1).close()
            except OSError:
                closed.append(port)
        if not waiting and not closed:
            return
        if time.monotonic() > deadline:
            raise RuntimeError(f"not ready: {sorted(waiting)} {closed}")
        time.sleep(0.1)


def main():
    os.umask(0o077)
    for folder in (SHARE, PRIVATE, LOGS, OCSERV, OPENVPN):
        folder.mkdir(parents=True)
    # ocserv's workers run as nobody and look into the group folder.
    LAB.chmod(0o711)
    OCSERV.chmod(0o711)
    try:
        network()
        account = accounts()
        certificates(account)
        profiles()
        serve(("0.0.0.0", 8080), Web)
        serve(("0.0.0.0", 4450), Sso, tls=True)
        threading.Thread(target=dns, daemon=True).start()
        wait_ready(ocserv(account), openvpn())
        serve((f"{os.environ['LAB_PREFIX']}.10", 8081), Control)
        result = "ok"
    except Exception as error:  # reported by the driver, which reads the file
        result = f"{type(error).__name__}: {error}"
    temporary = write(LAB / "ready.part", result)
    temporary.rename(LAB / "ready")
    print(result, file=sys.stderr)
    threading.Event().wait()


if __name__ == "__main__":
    main()
