#!/usr/bin/env python3
"""Interop test of the built-in SSH engine against a real OpenSSH server.

Run: python3 -B scripts/test-ssh-engine.py target/debug/rs-termix

Builds scripts/ssh-engine with podman (or docker), starts it on a random
loopback port and drives the binary's HTTP and WebSocket API. Accounts,
passwords and keys are generated for this run. The binary gets a temporary
HOME, XDG directories and database, and no agent or session bus, so the
built-in engine cannot reach ~/.ssh or the keyring. System OpenSSH ignores
HOME: a consumer that wrongly falls back to it fails its case. That ssh reads no
ssh_config (`-F none`) but can still consult the caller's default
~/.ssh/known_hosts and identity files (with strict host-key checking, so it
writes nothing). The container, image and directory are removed afterwards; a
container or image that cannot be removed is reported and fails the run.
Standard library only.

Set RS_TERMIX_CONTAINER to "docker" or "podman" to choose the tool. Exit status
is 0 on success, 1 on a failed case and 77 when neither tool is installed.
"""
import argparse
import base64
import hashlib
import http.client
import json
import os
from pathlib import Path
import re
import secrets
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
import traceback
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

FIXTURE = Path(__file__).resolve().with_name("ssh-engine")
# In the container's /etc/hosts only; .test never resolves publicly.
REMOTE_NAME = "interop-web.test"
# One account for each saved host: the catalog holds a username, server and port
# only once. Keys are authorized for the account of the same name.
ACCOUNTS = ("password", "held", "kbd", "ed25519", "rsa", "locked", "phrased",
            "refused", "wrong", "single")


class Failure(Exception):
    pass


def check(condition, message):
    if not condition:
        raise Failure(message)


def wait_for(what, condition, seconds=20):
    deadline = time.monotonic() + seconds
    while True:
        value = condition()
        if value:
            return value
        check(time.monotonic() < deadline, f"timed out waiting for {what}")
        time.sleep(0.1)


# --- container -------------------------------------------------------------


class Container:
    def __init__(self, tool):
        self.tool = tool
        self.name = f"rs-termix-interop-{secrets.token_hex(6)}"
        self.image = f"{self.name}:run"
        self.port = 0

    def run(self, *args, data=None, seconds=120):
        done = subprocess.run(
            [self.tool, *args], input=data, capture_output=True, timeout=seconds
        )
        if done.returncode:
            tail = done.stderr.decode(errors="replace")[-2000:]
            raise Failure(f"{self.tool} {args[0]} failed ({done.returncode}): {tail}")
        return done.stdout.decode(errors="replace")

    def shell(self, script, data=None):
        return self.run("exec", "-i", self.name, "sh", "-ec", script, data=data)

    def start(self, marker):
        self.run("build", "-t", self.image, "-f", str(FIXTURE / "Containerfile"),
                 str(FIXTURE), seconds=600)
        self.run("run", "-d", "--name", self.name, "-p", "127.0.0.1::22",
                 "--add-host", f"{REMOTE_NAME}:127.0.0.1",
                 "-e", f"WEB_MARKER={marker}", self.image)
        self.port = int(self.run("port", self.name, "22").strip().splitlines()[0]
                        .rsplit(":", 1)[1])
        self.wait_ssh()

    def wait_ssh(self):
        def banner():
            try:
                with socket.create_connection(("127.0.0.1", self.port), 2) as sock:
                    return sock.recv(64).startswith(b"SSH-2.0-OpenSSH")
            except OSError:
                return False

        wait_for("the OpenSSH banner", banner)

    def fingerprints(self):
        lines = self.shell("for f in /etc/ssh/ssh_host_*_key.pub; do ssh-keygen -lf $f; done")
        return {line.split()[1] for line in lines.splitlines()}

    def rotate_host_keys(self):
        old = self.fingerprints()
        self.shell("rm /etc/ssh/ssh_host_*; ssh-keygen -q -A; kill -HUP 1")
        check(not old & self.fingerprints(), "the host keys did not change")
        time.sleep(1)
        self.wait_ssh()

    def key(self, name, arguments, passphrase=""):
        """A new key pair inside the container, with the public half authorized."""
        return self.shell(
            f'read -r phrase || true; ssh-keygen -q {arguments} -N "$phrase" -C {name} -f /tmp/{name}; '
            f"install -d -m 700 -o {name} -g {name} /home/{name}/.ssh; "
            f"install -m 600 -o {name} -g {name} /tmp/{name}.pub /home/{name}/.ssh/authorized_keys; "
            f"cat /tmp/{name}; rm /tmp/{name} /tmp/{name}.pub",
            data=f"{passphrase}\n".encode(),
        )

    def logins(self, user):
        """Sign-ins of this account that sshd has logged."""
        done = subprocess.run([self.tool, "logs", self.name], capture_output=True, timeout=30)
        return len(re.findall(rf"Accepted \S+ for {user} from", done.stderr.decode(errors="replace")))

    def logs(self):
        done = subprocess.run([self.tool, "logs", self.name], capture_output=True, timeout=30)
        return done.stderr.decode(errors="replace")[-3000:]

    def remove(self):
        """Attempts both removals. Returns False if something may be left behind."""
        clean = True
        for args in (["rm", "-f", self.name], ["rmi", "-f", self.image]):
            try:
                done = subprocess.run([self.tool, *args], capture_output=True, timeout=120)
            except subprocess.TimeoutExpired:
                problem = "timed out"
            else:
                problem = done.stderr.decode(errors="replace").strip()[-2000:]
                # A run that failed early has nothing to remove.
                if not done.returncode or re.search(
                        r"no such (container|image)|image not known", problem, re.I):
                    continue
            clean = False
            print(f"could not remove {args[-1]} ({self.tool} {args[0]}): {problem}",
                  file=sys.stderr)
        return clean


# --- the binary and its API -------------------------------------------------


class Runtime:
    def __init__(self, binary, root):
        self.root = root
        env = {
            key: value
            for key, value in os.environ.items()
            if key in ("PATH", "LANG", "LC_ALL", "TMPDIR")
        }
        for key, name in (("HOME", "home"), ("XDG_DATA_HOME", "data"),
                          ("XDG_CONFIG_HOME", "config"), ("XDG_CACHE_HOME", "cache"),
                          ("XDG_STATE_HOME", "state"), ("XDG_RUNTIME_DIR", "run")):
            path = root / name
            path.mkdir(mode=0o700)
            env[key] = str(path)
        env["RS_TERMIX_LOG"] = "debug"
        self.stderr = []
        self.process = subprocess.Popen(
            [binary, "--db", str(root / "catalog.sqlite3"), "serve", "--port", "0",
             "--enable-terminal", "--enable-docker"],
            env=env, cwd=root, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE, text=True,
        )
        self.ready = threading.Event()
        try:
            threading.Thread(target=self._read, daemon=True).start()
            check(self.ready.wait(20), "rs-termix did not print its address")
        except BaseException:
            # The caller has no object to stop yet.
            self.stop()
            raise

    def _read(self):
        for line in self.process.stderr:
            found = re.search(r"listening at http://127\.0\.0\.1:(\d+)#token=(\S+)", line)
            if found:
                self.port, self.token = int(found[1]), found[2]
                self.ready.set()
            else:
                self.stderr.append(line)

    def request(self, method, path, body=None, seconds=90):
        connection = http.client.HTTPConnection("127.0.0.1", self.port, timeout=seconds)
        try:
            connection.request(
                method, path, None if body is None else json.dumps(body),
                {"Authorization": f"Bearer {self.token}", "Content-Type": "application/json"},
            )
            response = connection.getresponse()
            text = response.read().decode(errors="replace")
        finally:
            connection.close()
        try:
            return response.status, json.loads(text) if text else None
        except ValueError:
            return response.status, text

    def post(self, path, body, status=200, seconds=90):
        got, reply = self.request("POST", path, body, seconds)
        check(got == status, f"POST {path} returned {got}, expected {status}: {reply}")
        return reply

    def prompts(self):
        return self.post("/api/ssh", {"action": "prompts"})["prompts"]

    def answering(self, responder, call):
        """Run `call` and answer the questions it raises. Returns (result, prompts)."""
        outcome, seen = {}, []

        def work():
            try:
                outcome["result"] = call()
            except BaseException as error:  # handed back to the caller
                outcome["error"] = error

        thread = threading.Thread(target=work, daemon=True)
        thread.start()
        deadline = time.monotonic() + 90
        answered = set()
        while thread.is_alive():
            check(time.monotonic() < deadline, "the request did not finish")
            for prompt in self.prompts():
                if prompt["id"] in answered:
                    continue
                answered.add(prompt["id"])
                seen.append(prompt)
                answer = responder(prompt) if len(seen) <= 12 else None
                self.post("/api/ssh", {"action": "answer", "id": prompt["id"],
                                       "answer": answer or {"type": "cancel"}})
            thread.join(0.1)
        if "error" in outcome:
            raise outcome["error"]
        return outcome["result"], seen

    def stop(self):
        if self.process.poll() is None:
            self.process.send_signal(signal.SIGINT)
            try:
                self.process.wait(10)
            except subprocess.TimeoutExpired:
                self.process.kill()
                self.process.wait()

    def output(self):
        """Everything the binary wrote: stderr and its log files."""
        text = "".join(self.stderr)
        for path in self.root.rglob("*.log*"):
            text += path.read_text(errors="replace")
        return text


class WebSocket:
    """The few parts of RFC 6455 that the terminal uses."""

    def __init__(self, port, path):
        self.sock = socket.create_connection(("127.0.0.1", port), 30)
        nonce = base64.b64encode(os.urandom(16)).decode()
        authority = f"127.0.0.1:{port}"
        self.sock.sendall(
            (f"GET {path} HTTP/1.1\r\nHost: {authority}\r\nOrigin: http://{authority}\r\n"
             "Upgrade: websocket\r\nConnection: Upgrade\r\n"
             f"Sec-WebSocket-Key: {nonce}\r\nSec-WebSocket-Version: 13\r\n\r\n").encode()
        )
        self.buffer = b""
        while b"\r\n\r\n" not in self.buffer:
            self.buffer += self._receive()
        head, self.buffer = self.buffer.split(b"\r\n\r\n", 1)
        check(b" 101 " in head.split(b"\r\n")[0] + b" ", "the WebSocket was refused")
        self.screen = b""
        self.states = []

    def _receive(self):
        data = self.sock.recv(65536)
        check(data, "the terminal socket closed")
        return data

    def _exact(self, count):
        while len(self.buffer) < count:
            self.buffer += self._receive()
        data, self.buffer = self.buffer[:count], self.buffer[count:]
        return data

    def send(self, payload, opcode=None):
        if opcode is None:
            opcode = 1 if isinstance(payload, str) else 2
        data = payload.encode() if isinstance(payload, str) else payload
        if len(data) < 126:
            head = bytes([0x80 | opcode, 0x80 | len(data)])
        else:
            check(len(data) < 65536, "test message too long")
            head = bytes([0x80 | opcode, 0x80 | 126]) + len(data).to_bytes(2, "big")
        mask = os.urandom(4)
        self.sock.sendall(head + mask + bytes(b ^ mask[i % 4] for i, b in enumerate(data)))

    def read(self):
        """Take one message into `screen` or `states`."""
        message, kind = b"", 0
        while True:
            first, second = self._exact(2)
            length = second & 0x7F
            if length == 126:
                length = int.from_bytes(self._exact(2), "big")
            elif length == 127:
                length = int.from_bytes(self._exact(8), "big")
            payload = self._exact(length)
            opcode = first & 0x0F
            if opcode == 9:
                self.send(payload, 10)
                continue
            if opcode == 10:
                continue
            check(opcode != 8, "the terminal socket closed")
            kind = opcode or kind
            message += payload
            if first & 0x80:
                break
        if kind == 1:
            self.states.append(json.loads(message))
        else:
            self.screen += message

    def until(self, what, condition, seconds=30):
        deadline = time.monotonic() + seconds
        while not condition():
            left = deadline - time.monotonic()
            late = f"timed out waiting for {what}; states {self.states}"
            check(left > 0, late)
            self.sock.settimeout(left)
            try:
                self.read()
            except TimeoutError:
                raise Failure(late) from None

    def state(self, name):
        return next((s for s in self.states if s.get("state") == name), None)

    def close(self):
        self.sock.close()


# --- local helpers ----------------------------------------------------------


def free_port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def http_get(sock, path="/marker"):
    sock.sendall(f"GET {path} HTTP/1.0\r\nHost: localhost\r\n\r\n".encode())
    data = b""
    while chunk := sock.recv(4096):
        data += chunk
    check(data.startswith(b"HTTP/1.0 200"), f"unexpected HTTP reply: {data[:80]!r}")
    return data.split(b"\r\n\r\n", 1)[1].decode().strip()


def read_exact(sock, count):
    data = b""
    while len(data) < count:
        chunk = sock.recv(count - len(data))
        check(chunk, "the SOCKS proxy closed the connection")
        data += chunk
    return data


def socks_get(port, host, target):
    with socket.create_connection(("127.0.0.1", port), 15) as sock:
        sock.sendall(b"\x05\x01\x00")
        check(read_exact(sock, 2) == b"\x05\x00", "SOCKS method refused")
        name = host.encode()
        sock.sendall(b"\x05\x01\x00\x03" + bytes([len(name)]) + name + target.to_bytes(2, "big"))
        reply = read_exact(sock, 4)
        check(reply[:3] == b"\x05\x00\x00", f"SOCKS CONNECT refused: {reply!r}")
        length = {1: 4, 4: 16}.get(reply[3]) or read_exact(sock, 1)[0]
        read_exact(sock, length + 2)
        return http_get(sock)


class Marker(ThreadingHTTPServer):
    """An HTTP server on this device, the target of the remote forward."""

    def __init__(self, marker):
        class Handler(BaseHTTPRequestHandler):
            def do_GET(self):
                self.send_response(200)
                self.end_headers()
                self.wfile.write(marker.encode())

            def log_message(self, *args):
                pass

        super().__init__(("127.0.0.1", 0), Handler)
        threading.Thread(target=self.serve_forever, daemon=True).start()


# --- cases -------------------------------------------------------------------


class Suite:
    def __init__(self, runtime, server, web_marker):
        self.rs = runtime
        self.server = server
        self.web_marker = web_marker
        self.password = secrets.token_urlsafe(18)
        self.kbd_password = secrets.token_urlsafe(18)
        self.passphrase = secrets.token_urlsafe(18)
        self.wrong = secrets.token_urlsafe(18)
        self.results = []
        self.hosts = {}
        self.keys = {}

    def provision(self):
        self.server.shell(
            f"for u in {' '.join(ACCOUNTS)}; do useradd --create-home --shell /bin/sh $u; done")
        self.server.shell("chpasswd", data="".join(
            f"{user}:{self.kbd_password if user == 'kbd' else self.password}\n"
            for user in ACCOUNTS).encode())
        self.keys = {
            "ed25519": self.server.key("ed25519", "-t ed25519"),
            "rsa": self.server.key("rsa", "-t rsa -b 3072 -m PEM"),
            "locked": self.server.key("locked", "-t ed25519", self.passphrase),
            "single": self.server.key("single", "-t ed25519"),
        }
        check("RSA PRIVATE KEY" in self.keys["rsa"], "the RSA key is not PEM")
        # The same public key as "locked", for the host that saves its passphrase.
        self.server.shell(
            "install -d -m 700 -o phrased -g phrased /home/phrased/.ssh; "
            "install -m 600 -o phrased -g phrased /home/locked/.ssh/authorized_keys "
            "/home/phrased/.ssh/authorized_keys")

    def case(self, name, function, needs=()):
        missing = [host for host in needs if host not in self.hosts]
        if missing:
            self.results.append((name, "SKIP", f"no {', '.join(missing)} host"))
        else:
            started = time.monotonic()
            try:
                note = function() or ""
                self.results.append((name, "PASS", note))
            except Exception as error:
                if not isinstance(error, Failure):
                    traceback.print_exc()
                self.results.append((name, "FAIL", str(error)))
            finally:
                # A failed case must not leave a question for the next one.
                for prompt in self.rs.prompts():
                    self.rs.request("POST", "/api/ssh", {
                        "action": "answer", "id": prompt["id"], "answer": {"type": "cancel"}})
            name, status, note = self.results[-1]
            print(f"{status} {name} ({time.monotonic() - started:.1f}s) {note}", flush=True)
            return
        print(f"SKIP {name}: {self.results[-1][2]}", flush=True)

    def profile(self, name):
        return {"name": name, "address": "127.0.0.1", "port": self.server.port,
                "username": name, "folder": "", "tags": [], "pinned": False}

    def add(self, name, **extra):
        status, reply = self.rs.request("POST", "/api/hosts", {
            **self.profile(name), "sshEngine": "builtin", "remember": False, **extra})
        check(status == 201, f"saving the host returned {status}: {reply}")
        check(reply.get("sshEngine") == "builtin", "the host is not on the built-in engine")
        for secret in (self.password, self.passphrase, "PRIVATE KEY"):
            check(secret not in json.dumps(reply), "the reply to a save carries a secret")
        self.hosts[name] = reply["id"]
        return reply["id"]

    def expected(self, name):
        return {"address": "127.0.0.1", "port": self.server.port, "username": name}

    def test(self, name, responder=lambda prompt: None):
        """The "Test connection" action. Returns (status, reply, prompts)."""
        (status, reply), prompts = self.rs.answering(responder, lambda: self.rs.request(
            "POST", "/api/ssh", {"action": "test", "hostId": self.hosts[name],
                                 "expected": self.expected(name)}))
        return status, reply, prompts

    def connected(self, name, method, responder=lambda prompt: None):
        status, reply, prompts = self.test(name, responder)
        kinds = [p["kind"] for p in prompts]
        check(status == 200, f"test returned {status}: {reply} after prompts {kinds}")
        check(reply["method"] == method, f"signed in with {reply['method']}, expected {method}")
        return prompts

    def secret(self, value):
        return {"type": "secret", "value": value, "remember": False}

    def first_use(self):
        self.add("password", auth="password")
        answers = {"host-key": {"type": "trust"}, "password": self.secret(self.password)}
        prompts = self.connected("password", "password", lambda p: answers.get(p["kind"]))
        kinds = [p["kind"] for p in prompts]
        check(kinds == ["host-key", "password"], f"prompts were {kinds}")
        offered = prompts[0]["fingerprint"]
        check(offered in self.server.fingerprints(), "the fingerprint is not the server's")
        check(prompts[0]["openssh"] == "none", "an empty HOME cannot know the key")
        status = self.rs.post("/api/ssh", {"action": "status", "hostId": self.hosts["password"]})
        check([k["fingerprint"] for k in status["hostKeys"]] == [offered], "the key was not stored")
        check(not status["savedPassword"], "a password was saved without Remember")
        return prompts[0]["algorithm"]

    def held_password(self):
        self.add("held", auth="password", password=self.password)
        prompts = self.connected("held", "password")
        check(not prompts, f"unexpected prompts {[p['kind'] for p in prompts]}")

    def keyboard_interactive(self):
        self.add("kbd", auth="password")

        def respond(prompt):
            if prompt["kind"] == "interactive":
                return {"type": "fields",
                        "values": [self.kbd_password for _ in prompt["fields"]]}
            if prompt["kind"] == "password":
                return self.secret(self.kbd_password)
            return None

        prompts = self.connected("kbd", "keyboard-interactive", respond)
        return f"prompts {[p['kind'] for p in prompts]}"

    def key_host(self, name, **extra):
        self.add(name, auth="key", privateKey=self.keys[name], **extra)
        prompts = self.connected(name, "key")
        check(not prompts, f"unexpected prompts {[p['kind'] for p in prompts]}")

    def passphrase_key(self):
        self.add("locked", auth="key", privateKey=self.keys["locked"])
        answers = [self.secret(self.wrong), self.secret(self.passphrase)]
        prompts = self.connected("locked", "key", lambda p: answers.pop(0)
                                 if p["kind"] == "passphrase" and answers else None)
        check([(p["kind"], p["retry"]) for p in prompts]
              == [("passphrase", False), ("passphrase", True)], f"prompts were {prompts}")

    def passphrase_on_save(self):
        status, reply = self.rs.request("POST", "/api/hosts", {
            **self.profile("refused"), "auth": "key", "sshEngine": "builtin",
            "privateKey": self.keys["locked"], "passphrase": self.wrong, "remember": False})
        check(status == 400, f"a wrong passphrase was accepted on save: {status}")
        check(self.wrong not in json.dumps(reply), "the error repeats the passphrase")
        hosts = self.rs.request("GET", "/api/hosts")[1]
        check(all(h["name"] != "refused" for h in hosts), "the refused host was saved")
        self.add("phrased", auth="key", privateKey=self.keys["locked"],
                 passphrase=self.passphrase)
        prompts = self.connected("phrased", "key")
        check(not prompts, "asked for a passphrase that came with the save")

    def wrong_password(self):
        self.add("wrong", auth="password")
        status, reply, prompts = self.test(
            "wrong", lambda p: self.secret(self.wrong) if p["kind"] == "password" else None)
        check(status == 400 and reply.get("code") == "auth-failed", f"got {status}: {reply}")
        retries = [(p["kind"], p["retry"]) for p in prompts]
        check(retries == [("password", False), ("password", True), ("password", True)],
              f"prompts were {retries}")
        check(self.wrong not in json.dumps(reply), "the error repeats the password")

    def docker_exec(self):
        host = {"id": self.hosts["ed25519"], **self.expected("ed25519")}
        reply, prompts = self.rs.answering(lambda p: None, lambda: self.rs.post(
            "/api/docker", {"host": host, "op": {"action": "list"}}))
        check(not prompts, "Docker asked a question")
        names = {(row["kind"], row["name"]) for row in reply["rows"]}
        check(("container", "interop-web") in names, f"rows were {names}")
        self.docker_ran("ed25519")

    def docker_ran(self, user):
        """The stand-in CLI records its calls in the home of the account that ran it."""
        calls = self.server.shell(f"cat /home/{user}/docker-calls")
        check("--context default container ls" in calls, "the CLI did not run on the server")

    def open_terminal(self, name):
        host_id = self.hosts[name]
        ticket = self.rs.post("/api/terminal-ticket", {
            "hostId": host_id, "expected": self.expected(name)})["ticket"]
        socket_ = WebSocket(self.rs.port, f"/api/terminal/{host_id}")
        try:
            socket_.send(ticket)
            socket_.until("the open state", lambda: socket_.state("open"))
        except BaseException:
            socket_.close()
            raise
        return socket_

    def echo(self, socket_, name):
        """A round trip that the echo of the typed line cannot satisfy."""
        word = secrets.token_hex(6)
        socket_.send(f"echo {word}-$((6*7))-$(id -un)\n".encode())
        socket_.until("the shell's reply",
                      lambda: f"{word}-42-{name}".encode() in socket_.screen)

    def terminal(self):
        socket_ = self.open_terminal("ed25519")
        try:
            socket_.send(b"echo sum=$((6*7)) user=$(id -un)\n")
            socket_.until("echo", lambda: b"sum=42 user=ed25519" in socket_.screen)
            socket_.send('{"cols":99,"rows":33}')
            socket_.send(b"sleep 1; echo size=$(stty size)\n")
            socket_.until("the new size", lambda: b"size=33 99" in socket_.screen)
            socket_.send(b"exit 3\n")
            socket_.until("the exit status", lambda: socket_.state("ended"))
            check(socket_.state("ended")["exit"] == 3, f"states {socket_.states}")
        finally:
            socket_.close()

    def target(self, name):
        return {"id": self.hosts[name], **self.expected(name)}

    def files(self, name, action, **op):
        return self.rs.request("POST", "/api/files/v2", {
            "target": self.target(name), "op": {"action": action, **op}})

    def act(self, row, action, **extra):
        return self.rs.post(f"/api/files/transfers/{row['id']}", {"action": action, **extra})

    def reached(self, name, row, state):
        """Wait on the stream that the page follows for the transfer's state."""
        issued = self.rs.post("/api/files/stream", {"target": self.target(name)})
        socket_ = WebSocket(self.rs.port, f"/api/stream/{issued['id']}")

        def found():
            if not socket_.states:
                return None
            current = next(r for r in socket_.states[-1]["items"] if r["id"] == row["id"])
            check(current["state"] == state
                  or current["state"] not in ("done", "failed", "cancelled"),
                  f"the transfer is {current}")
            return current if current["state"] == state else None

        try:
            socket_.send(issued["ticket"])
            socket_.until(f"the transfer to be {state}", found)
        finally:
            socket_.close()

    def plan_upload(self, name, path, data):
        folder, file = path.rsplit("/", 1)
        return self.rs.post("/api/files/transfers", {
            "target": self.target(name), "kind": "upload", "folder": folder,
            "entries": [{"path": file, "kind": "file", "size": len(data)}]})

    def send_file(self, row, data, wait=True):
        """The body of a planned upload. Returns (status, reply).

        `wait` asks again while the transfer waits for its turn; a row that
        waits for a decision answers the same way and is asked once."""
        def put():
            connection = http.client.HTTPConnection("127.0.0.1", self.rs.port, timeout=90)
            try:
                connection.request(
                    "PUT", f"/api/files/transfers/{row['id']}/0", data,
                    {"Authorization": f"Bearer {self.rs.token}",
                     "Content-Type": "application/octet-stream", "X-Rs-Termix-Request": "1"})
                response = connection.getresponse()
                text = response.read().decode(errors="replace")
            finally:
                connection.close()
            reply = json.loads(text) if text else None
            queued = wait and isinstance(reply, dict) and reply.get("code") == "transfer-queued"
            return None if queued else (response.status, reply)

        return wait_for("the upload's turn", put, 90)

    def upload(self, name, path, data, replace=False):
        row = self.plan_upload(name, path, data)
        if replace:
            file = path.rsplit("/", 1)[1]
            check(row["state"] == "conflict", f"the existing file was not noticed: {row}")
            self.act(row, "decide", files={file: "replace"})
        else:
            check(not row["conflicts"], f"unexpected conflict: {row}")
        status, reply = self.send_file(row, data)
        check(status == 204, f"upload returned {status}: {reply}")
        self.reached(name, row, "done")

    def download(self, name, path):
        row = self.rs.post("/api/files/transfers", {
            "target": self.target(name), "kind": "download", "paths": [path]})
        url = self.act(row, "ticket")["url"]
        connection = http.client.HTTPConnection("127.0.0.1", self.rs.port, timeout=90)
        try:
            connection.request("GET", url)
            response = connection.getresponse()
            data = response.read()
        finally:
            connection.close()
        check(response.status == 200, f"download returned {response.status}")
        self.reached(name, row, "done")
        return data

    def sftp(self):
        path = "/home/ed25519/upload.bin"
        for replace, data in ((False, os.urandom(3 * 1024 * 1024)), (True, os.urandom(70_000))):
            self.upload("ed25519", path, data, replace)
            digest = hashlib.sha256(data).hexdigest()
            remote = self.server.shell(f"sha256sum {path}").split()[0]
            check(remote == digest, "the file on the server differs")
            got = hashlib.sha256(self.download("ed25519", path)).hexdigest()
            check(got == digest, "the download differs")
        # Without the decision to replace, nothing is taken.
        row = self.plan_upload("ed25519", path, b"x")
        check(row["state"] == "conflict", f"the existing file was not noticed: {row}")
        status, reply = self.send_file(row, b"x", wait=False)
        check(status == 409, f"an upload without replace returned {status}: {reply}")
        self.act(row, "cancel")
        remote = self.server.shell(f"sha256sum {path}").split()[0]
        check(remote == digest, "a refused upload changed the file")
        status, reply = self.files("ed25519", "list", path="/home/ed25519")
        check(status == 200, f"list returned {status}: {reply}")
        entry = next((e for e in reply["entries"] if e["name"] == "upload.bin"), None)
        check(entry and entry["size"] == 70_000, f"listing shows {entry}")

    def tunnel(self, key):
        rows = self.rs.post("/api/network", {"action": "list"})["rows"]
        return next(r for r in rows if r["profile"]["id"] == key["id"])

    def start_tunnel(self, kind, listen, target="", target_port=0, host="ed25519"):
        spec = {"name": f"{kind}-{listen}", "kind": kind, "listenPort": listen,
                "target": target, "targetPort": target_port,
                "host": {"id": self.hosts[host], **self.expected(host)}}
        listing = self.rs.post("/api/network", {"action": "save", "spec": spec})
        row = next(r for r in listing["rows"] if r["profile"]["spec"]["name"] == spec["name"])
        key = {"id": row["profile"]["id"], "revision": row["profile"]["revision"]}
        self.rs.post("/api/network", {"action": "start", **key, "review": row["review"]})

        def running():
            current = self.tunnel(key)
            check(current["running"], f"the tunnel stopped: {current['state']} {current['detail']}")
            return current if current["state"] == "running" else None

        row = wait_for(f"the {kind} tunnel", running)
        check(row.get("traffic") is not None, "the tunnel is not on the built-in engine")
        return key

    def stop_tunnel(self, key):
        self.rs.post("/api/network", {"action": "stop", **key})

    def local_forward(self):
        port = free_port()
        key = self.start_tunnel("local", port, "127.0.0.1", 8000)
        try:
            with socket.create_connection(("127.0.0.1", port), 15) as sock:
                check(http_get(sock) == self.web_marker, "wrong reply through the forward")
        finally:
            self.stop_tunnel(key)

    def dynamic_forward(self):
        port = free_port()
        key = self.start_tunnel("dynamic", port)
        try:
            # Only the container knows this name, so the server must resolve it.
            check(socks_get(port, REMOTE_NAME, 8000) == self.web_marker,
                  "wrong reply through SOCKS")
        finally:
            self.stop_tunnel(key)

    def remote_forward(self):
        marker = secrets.token_hex(12)
        local = Marker(marker)
        try:
            listen = 20000 + secrets.randbelow(20000)
            key = self.start_tunnel("remote", listen, "127.0.0.1", local.server_address[1])
            try:
                got = self.server.shell(
                    "python3 -c 'import urllib.request as u; "
                    f'print(u.urlopen("http://127.0.0.1:{listen}/", timeout=10).read().decode())\'')
                check(got.strip() == marker, "wrong reply through the remote forward")
            finally:
                self.stop_tunnel(key)
        finally:
            local.shutdown()
            local.server_close()

    def forwarded(self, port):
        with socket.create_connection(("127.0.0.1", port), 15) as sock:
            sock.settimeout(15)
            check(http_get(sock) == self.web_marker, "wrong reply through the forward")

    def one_session_per_connection(self):
        """`MaxSessions 1`: a terminal, a file view, a remote command and a tunnel
        at the same time need more than one connection, without a question."""
        self.add("single", auth="key", privateKey=self.keys["single"])
        port = free_port()
        terminal = self.open_terminal("single")
        try:
            self.echo(terminal, "single")
            check(self.server.logins("single") == 1, "the terminal used several connections")
            key = self.start_tunnel("local", port, "127.0.0.1", 8000, host="single")
            try:
                self.forwarded(port)
                second = self.open_terminal("single")
                try:
                    self.echo(second, "single")
                    # Both terminals stay open, so each of these needs a third session.
                    data = os.urandom(200_000)
                    path = "/home/single/upload.bin"
                    self.upload("single", path, data)
                    check(self.download("single", path) == data, "the download differs")
                    host = {"id": self.hosts["single"], **self.expected("single")}
                    rows = self.rs.post(
                        "/api/docker", {"host": host, "op": {"action": "list"}})["rows"]
                    check(any(row["name"] == "interop-web" for row in rows), f"rows were {rows}")
                    self.docker_ran("single")
                    self.echo(second, "single")
                    self.echo(terminal, "single")
                    self.forwarded(port)
                finally:
                    second.close()
                check(not self.rs.prompts(), "an overflow connection asked a question")
            finally:
                self.stop_tunnel(key)
            self.echo(terminal, "single")
            check([s["state"] for s in terminal.states if s.get("state") != "connecting"] == ["open"],
                  f"the first terminal was interrupted: {terminal.states}")
        finally:
            terminal.close()
        logins = self.server.logins("single")
        # Three sessions at once need three connections; the pool holds at most four.
        check(3 <= logins <= 4, f"{logins} connections were used")
        return f"{logins} connections"

    def paused_server(self):
        """The server stops answering and comes back, as after a network outage."""
        port = free_port()
        terminal = self.open_terminal("ed25519")
        try:
            self.echo(terminal, "ed25519")
            key = self.start_tunnel("local", port, "127.0.0.1", 8000)
            try:
                self.forwarded(port)
                self.server.run("pause", self.server.name)
                try:
                    paused = time.monotonic()
                    # Keepalive: every 15 s, given up after two unanswered ones.
                    terminal.until("the reconnecting state",
                                   lambda: terminal.state("reconnecting"), 90)
                    noticed = time.monotonic() - paused
                    row = wait_for("the tunnel to reconnect", lambda: (
                        lambda r: r if r["state"] != "running" else None)(self.tunnel(key)), 30)
                    check(row["state"] == "reconnecting" and row["running"],
                          f"the tunnel is {row['state']}: {row['detail']}")
                    with socket.socket() as sock:
                        check(sock.connect_ex(("127.0.0.1", port)) == 0,
                              "the tunnel gave up its local port")
                finally:
                    self.server.run("unpause", self.server.name)
                resumed = time.monotonic()
                count = len(terminal.states)
                terminal.until("the terminal to recover", lambda: any(
                    s.get("state") == "open" for s in terminal.states[count:]), 90)
                self.echo(terminal, "ed25519")
                wait_for("the tunnel to recover",
                         lambda: self.tunnel(key)["state"] == "running", 90)
                self.forwarded(port)
                check(not self.rs.prompts(), "an automatic reconnect asked a question")
                return (f"noticed after {noticed:.0f} s, "
                        f"recovered {time.monotonic() - resumed:.0f} s after the server")
            finally:
                self.stop_tunnel(key)
        finally:
            terminal.close()

    def changed_host_key(self):
        old = self.server.fingerprints()
        self.server.rotate_host_keys()
        new = self.server.fingerprints()

        def refused():
            status, reply, prompts = self.test("password")
            check(status == 400 and reply.get("code") == "host-key-changed",
                  f"got {status}: {reply}")
            check(not prompts, "a changed key was offered as a question")
            return reply["hostKey"]

        key = refused()
        check(key["offered"]["fingerprint"] in new, "offered fingerprint is not the new one")
        stored = [k["fingerprint"] for k in key["stored"]]
        check(stored and set(stored) <= old, "stored fingerprint is not the trusted one")
        refused()  # Refusing once does not make it trusted.
        # Judged at the end, so that the rest of this case still runs.
        # "wrong" never signed in. A host with a live pooled connection would rightly
        # reuse that one, which was verified before the keys changed.
        sftp_status, sftp_reply = self.files("wrong", "list", path="/")

        forget = {"action": "forgetHostKey", "address": "127.0.0.1", "port": self.server.port}
        self.rs.post("/api/ssh", {**forget, "fingerprint": key["offered"]["fingerprint"]},
                     status=409)
        removed = self.rs.post("/api/ssh", {**forget, "fingerprint": stored[0]})["removed"]
        check(removed >= 1, "nothing was forgotten")
        status, reply, prompts = self.test("password")
        check([p["kind"] for p in prompts] == ["host-key"] and reply.get("code") == "cancelled",
              f"after forgetting: {status} {reply} {[p['kind'] for p in prompts]}")
        check(prompts[0]["fingerprint"] in new, "the new prompt shows another key")
        answers = {"host-key": {"type": "trust"}, "password": self.secret(self.password)}
        self.connected("password", "password", lambda p: answers.get(p["kind"]))
        check(sftp_status == 400 and sftp_reply.get("code") == "host-key-changed",
              "everything else passed, but SFTP did not report the changed key: "
              f"{sftp_status}: {sftp_reply}")

    def no_secrets_in_output(self):
        output = self.rs.output()
        check(output, "no output to inspect")
        for label, value in (("password", self.password), ("password", self.kbd_password),
                             ("passphrase", self.passphrase), ("wrong secret", self.wrong)):
            check(value not in output, f"a {label} appears in the output")
        for pem in self.keys.values():
            check(pem.splitlines()[2] not in output, "key material appears in the output")

    def run(self):
        self.case("trust prompt, then password", self.first_use)
        self.case("password supplied on save", self.held_password, ["password"])
        self.case("PAM keyboard-interactive", self.keyboard_interactive, ["password"])
        self.case("Ed25519 key", lambda: self.key_host("ed25519"), ["password"])
        self.case("RSA PEM key", lambda: self.key_host("rsa"), ["password"])
        self.case("passphrase key, wrong then right", self.passphrase_key, ["password"])
        self.case("passphrase on save", self.passphrase_on_save, ["password"])
        self.case("wrong password", self.wrong_password, ["password"])
        self.case("remote exec (Docker CLI over SSH)", self.docker_exec, ["ed25519"])
        self.case("terminal echo, resize, exit status", self.terminal, ["ed25519"])
        self.case("SFTP upload, download, replace, list", self.sftp, ["ed25519"])
        self.case("local forward", self.local_forward, ["ed25519"])
        self.case("dynamic SOCKS5 forward", self.dynamic_forward, ["ed25519"])
        self.case("remote forward", self.remote_forward, ["ed25519"])
        self.case("MaxSessions 1: terminals, files, exec and a tunnel at once",
                  self.one_session_per_connection, ["password"])
        self.case("paused server: terminal and tunnel recover", self.paused_server, ["ed25519"])
        self.case("changed host key refused until forgotten", self.changed_host_key,
                  ["password", "ed25519", "wrong"])
        self.case("no secrets in output or log", self.no_secrets_in_output)


def container_tool():
    chosen = os.environ.get("RS_TERMIX_CONTAINER")
    for tool in [chosen] if chosen else ["podman", "docker"]:
        if shutil.which(tool):
            return tool
    return None


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("binary", type=Path, help="the rs-termix binary to test")
    binary = parser.parse_args().binary.resolve()
    if not binary.is_file():
        parser.error(f"no binary at {binary}")
    tool = container_tool()
    if not tool:
        print("SKIP: neither podman nor docker is installed")
        return 77

    def stop(number, frame):
        raise KeyboardInterrupt

    signal.signal(signal.SIGTERM, stop)
    server = Container(tool)
    with tempfile.TemporaryDirectory(prefix="rs-termix-interop-") as directory:
        root = Path(directory)
        # A copy, so a concurrent rebuild cannot change the binary mid-run.
        copy = root / "rs-termix"
        shutil.copy2(binary, copy)
        runtime = None
        try:
            marker = secrets.token_hex(12)
            server.start(marker)
            print(f"OpenSSH container ready ({tool}, loopback port {server.port})", flush=True)
            state = root / "runtime"
            state.mkdir()
            runtime = Runtime(str(copy), state)
            suite = Suite(runtime, server, marker)
            suite.provision()
            suite.run()
            if any(result[1] == "FAIL" for result in suite.results):
                # Only the synthetic accounts appear in it.
                print(f"--- sshd log ---\n{server.logs()}", file=sys.stderr)
        except Exception:
            if server.port:
                print(f"--- sshd log ---\n{server.logs()}", file=sys.stderr)
            raise
        finally:
            if runtime:
                runtime.stop()
            removed = server.remove()
        failed = [r for r in suite.results if r[1] != "PASS"]
        print(f"{len(suite.results) - len(failed)} of {len(suite.results)} cases passed")
        return 1 if failed or not removed else 0


if __name__ == "__main__":
    sys.exit(main())
