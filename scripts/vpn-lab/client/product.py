#!/usr/bin/env python3
"""The product cases of the lab. Usage: product.py CASE

Runs as root in the client container. The product (/opt/rs-termix) runs as the
ordinary user "lab" with "serve --enable-vpn" and a throwaway database, and is
driven through its HTTP API only, as the web page does. Root is used to look at
the network, the processes and the files, and to end a client. Prints one line
of details and exits 0, or the reason with the product's log and exits 1.
Standard library only.
"""
from base64 import b64encode
from concurrent.futures import ThreadPoolExecutor
import contextlib
import json
import os
from pathlib import Path
import pwd
import re
import shutil
import signal
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.parse
import urllib.request

import lab
from lab import Failure, PREFIX, SHARE, account, check, run, wait_for

BINARY = "/opt/rs-termix"
NM_LOG = Path("/tmp/nm.log")
BUS = Path("/tmp/lab-session-bus")
CLIENTS = ("openconnect", "openvpn", "openvpn.real")
# Server modes: ocserv's tunnel network is 10.71.(port - 4430), OpenVPN's 10.72.(port - 1190).
OCSERV = {"password": 4431, "one-time-code": 4432, "group": 4433, "certificate": 4434,
          "certificate-password": 4435, "full-tunnel": 4436, "banner": 4437}
OPENVPN = {"certificate": 1194, "encrypted-key": 1194, "password": 1195, "tls-crypt": 1196,
           "static-challenge": 1197, "tcp": 1198, "full-tunnel": 1199, "dynamic-challenge": 1200,
           "tls-crypt-v2": 1201}
# The product's own states that end an attempt.
ENDED = ("failed", "needs-sign-in")
# Longer than the 20 s of silence after which Linux notices an outage (section 8.1).
PAUSE = 35

PRODUCT = None
# The server of the running case, whose log a failure shows.
SERVER = None


def control(action, name, seconds_to_answer=30, **query):
    """The server's control port, on its lab address."""
    url = f"http://{PREFIX}.10:8081/{action}?" + urllib.parse.urlencode({"name": name, **query})
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    try:
        with opener.open(url, timeout=seconds_to_answer) as reply:
            return reply.read().decode(errors="replace")
    except urllib.error.HTTPError as error:
        raise Failure(f"control {action} {name}: {error.read().decode(errors='replace')}") from None


# Lines of the server logs that mean: a client connected and got a session ...
CONNECTIONS = {"ocserv": r"sec-mod: initiating session", "openvpn": r"Peer Connection Initiated"}
# ... and somebody signed in to ocserv with a password, not with a session cookie.
PASSWORD_SIGN_IN = r"sec-mod: using '[^']*' authentication to authenticate user"
REFUSED = r"TLS Auth Error: Auth Username/Password verification failed"


def count(server, pattern):
    return len(re.findall(pattern, control("log", server)))


def pids(*names):
    found = []
    for folder in Path("/proc").glob("[0-9]*"):
        with contextlib.suppress(OSError):
            if (folder / "comm").read_text().strip() in names and (folder / "cmdline").read_bytes():
                found.append(int(folder.name))
    return found


def session_bus():
    """A login session of the ordinary user with an unlocked keyring, as on a desktop."""
    if BUS.exists() and pids("gnome-keyring-d"):
        return BUS.read_text()
    lab_user = pwd.getpwnam("lab")
    runtime = Path("/run/user/lab")
    runtime.mkdir(parents=True, exist_ok=True)
    os.chown(runtime, lab_user.pw_uid, lab_user.pw_gid)
    runtime.chmod(0o700)
    who = {"user": "lab", "group": "lab", "extra_groups": []}
    env = {"HOME": "/home/lab", "PATH": "/usr/bin:/bin", "XDG_RUNTIME_DIR": str(runtime)}
    daemon = subprocess.Popen(["dbus-daemon", "--session", "--nofork", "--print-address=1"],
                              stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, env=env,
                              start_new_session=True, **who)
    address = daemon.stdout.readline().decode().strip()
    check(address.startswith("unix:"), "no session bus")
    env["DBUS_SESSION_BUS_ADDRESS"] = address
    keyring = subprocess.Popen(["gnome-keyring-daemon", "--foreground", "--components=secrets", "--unlock"],
                               env=env, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL,
                               stderr=subprocess.DEVNULL, start_new_session=True, **who)
    keyring.stdin.write(os.urandom(16).hex().encode())
    keyring.stdin.close()
    wait_for("the keyring", lambda: Path("/home/lab/.local/share/keyrings/login.keyring").exists(), 10)
    BUS.write_text(address)
    return address


class Product:
    def __init__(self):
        self.folder = Path("/tmp/product") / os.urandom(4).hex()
        self.folder.mkdir(parents=True)
        lab_user = pwd.getpwnam("lab")
        os.chown(self.folder, lab_user.pw_uid, lab_user.pw_gid)
        self.folder.parent.chmod(0o711)
        self.output = self.folder / "output.log"
        env = {"HOME": "/home/lab", "PATH": "/usr/bin:/bin", "XDG_RUNTIME_DIR": "/run/user/lab",
               "DBUS_SESSION_BUS_ADDRESS": session_bus()}
        with open(self.output, "wb") as log:
            self.process = subprocess.Popen(
                [BINARY, "--db", str(self.folder / "hosts.sqlite3"), "--verbose", "serve",
                 "--enable-vpn", "--port", "0"],
                stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT, env=env,
                user="lab", group="lab", extra_groups=[], start_new_session=True)
        self.opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        self.last = None
        self.prompted = []

        def address():
            check(self.process.poll() is None, f"the product exited with {self.process.returncode}")
            return re.search(r"(http://127\.0\.0\.1:\d+)/?#token=([A-Za-z0-9-]+)",
                             self.output.read_text(errors="replace"))

        self.base, self.token = wait_for("the product", address, 20).groups()

    # --- the public API ----------------------------------------------------

    def api(self, path, body=None):
        request = urllib.request.Request(
            self.base + path, None if body is None else json.dumps(body).encode(),
            headers={"Authorization": "Bearer " + self.token, "Origin": self.base,
                     "Content-Type": "application/json"})
        try:
            with self.opener.open(request, timeout=30) as reply:
                return reply.status, json.loads(reply.read())
        except urllib.error.HTTPError as error:
            return error.code, json.loads(error.read() or b"{}")
        except OSError as error:
            raise Failure(f"the product does not answer {path}: {error}") from None

    def network(self, action, status=200, **data):
        code, reply = self.api("/api/network", {"action": action, **data})
        check(code == status, f"{action} answered {code}, not {status}: {json.dumps(reply)[:600]}")
        return reply

    def status(self):
        code, reply = self.api("/api/status")
        check(code == 200, f"status answered {code}")
        if reply.get("vpn"):
            self.last = reply["vpn"]
        return reply

    def vpn(self):
        return self.status().get("vpn") or {"stage": "off"}

    def rows(self):
        return self.network("list")["rows"]

    def save(self, spec, **more):
        before = {row["profile"]["id"] for row in self.rows()}
        listing = self.network("saveVpn", spec=spec, remember=False, connect=False, **more)
        return next(row for row in listing["rows"] if row["profile"]["id"] not in before)

    def connect(self, row, **more):
        profile = row["profile"]
        return self.network("connect", id=profile["id"], revision=profile["revision"], **more)

    def disconnect(self, row):
        self.network("disconnect", id=row["profile"]["id"])
        wait_for("the stage 'off'", lambda: self.vpn()["stage"] == "off", 20)

    def drive(self, answers, stages=("connected",), seconds=45, ended=ENDED):
        """Polls the status and answers the questions until one of the stages.
        Returns the status, what was asked, and when the last answer was given."""
        asked, answered, last = [], set(), time.monotonic()
        end = last + seconds
        while True:
            reply = self.status()
            for prompt in reply.get("prompts", []):
                if prompt["id"] in answered:
                    continue
                answered.add(prompt["id"])
                self.prompted.append(prompt)
                what, answer = respond(prompt, answers)
                asked.append(what)
                code, result = self.api("/api/ssh", {"action": "answer", "id": prompt["id"], "answer": answer})
                check(code == 200, f"answering {what} answered {code}: {result}")
                last = time.monotonic()
            vpn = reply.get("vpn") or {"stage": "off"}
            if vpn["stage"] in stages and not reply.get("prompts"):
                return vpn, asked, last
            check(vpn["stage"] not in ended or vpn["stage"] in stages,
                  f"ended as {describe(vpn)} after being asked {asked}")
            check(time.monotonic() < end, f"no {'/'.join(stages)} in {seconds} s: {describe(vpn)}, asked {asked}")
            time.sleep(0.1)

    # --- its process -------------------------------------------------------

    def kill(self):
        with contextlib.suppress(ProcessLookupError):
            os.killpg(self.process.pid, signal.SIGKILL)
        self.process.wait()

    def close(self):
        if self.process.poll() is None:
            self.process.send_signal(signal.SIGINT)
            try:
                self.process.wait(20)
            except subprocess.TimeoutExpired:
                self.kill()

    def log(self):
        lines = self.output.read_text(errors="replace").splitlines()
        for path in sorted(self.folder.rglob("*.log")):
            if path != self.output:
                lines += path.read_text(errors="replace").splitlines()
        # The first line printed holds the token of this run.
        return "\n".join(line for line in lines if "#token=" not in line)


def describe(vpn):
    error = vpn.get("error") or {}
    return f"stage {vpn.get('stage')}" + (f", {error.get('code')}: {error.get('message')}" if error else "")


def respond(prompt, answers):
    """What was asked, in a word, and the answer to it."""
    kind = prompt["kind"]
    if kind == "certificate":
        check(not prompt["changed"], "the server's certificate is reported as changed")
        return "certificate", {"type": "trust-once"}

    def value(name):
        check(name in answers, f"asked for {name}, which this case does not expect: "
              f"{json.dumps({k: v for k, v in prompt.items() if k != 'id'})[:400]}")
        found = answers[name]
        return found() if callable(found) else found

    if kind in ("password", "passphrase"):
        return kind, {"type": "secret", "value": value(kind), "remember": answers.get("remember", False)}
    if kind == "choice":
        answers["offered"] = prompt["choices"]
        wanted = value("group").lower()
        index = next((i for i, text in enumerate(prompt["choices"]) if wanted in text.lower()), None)
        check(index is not None, f"{wanted!r} is not offered: {prompt['choices']}")
        return "group", {"type": "choice", "index": index, "remember": True}
    check(kind == "interactive", f"asked a question of the kind {kind}")
    said = f"{prompt['title']} {prompt['instructions']}"
    values, names = [], []
    for field in prompt["fields"]:
        label = field["label"].lower()
        if re.search(r"one-time|otp|code|sent you", f"{label} {said}".lower()) and "user" not in label:
            name = "code"
        elif "user" in label:
            name = "username"
        elif "password" in label:
            name = "password"
        else:
            name = "code"
        names.append(name)
        values.append(value(name))
    return "+".join(names), {"type": "fields", "values": values}


# --- profiles ----------------------------------------------------------------


def base_answers(**more):
    a = account()
    return {"password": a["password"], "username": a["user"], **more}


def openconnect_profile(gateway, username="", protocol="anyconnect", group="", files=()):
    spec = {"name": "", "kind": "openconnect", "gateway": gateway, "protocol": protocol,
            "username": username}
    if group:
        spec["group"] = group
    more = {}
    if files:
        more["certificate"] = {"files": [
            {"name": name, "data": b64encode((SHARE / name).read_bytes()).decode()} for name in files]}
    return PRODUCT.save(spec, **more)


def ocserv(mode, group=""):
    """Saves the profile of this server mode. Returns it and what the user would type."""
    global SERVER
    SERVER = server_of("ocserv", mode)
    a = account()
    user, answers = a["user"], base_answers()
    files = ()
    if mode == "non-ascii-password":
        mode, user = "password", a["nonAsciiUser"]
        answers = {"password": a["nonAsciiPassword"], "username": user}
    if mode.startswith("certificate"):
        files = ("client.crt", "client.key")
    if mode == "certificate":
        user, answers = "", {}
    if mode == "one-time-code":
        answers["code"] = lambda: lab.one_time_code(a["totp"])
    if mode == "group":
        answers["group"] = "admins"
    return openconnect_profile(f"vpn-server:{OCSERV[mode]}", user, group=group, files=files), answers


def openvpn(mode, routing=None):
    """Imports the profile of this server mode, as the form does."""
    global SERVER
    SERVER = server_of("openvpn", mode)
    a = account()
    text = (SHARE / "profiles" / f"{mode}.ovpn").read_text()
    file = {"name": f"{mode}.ovpn", "text": text}
    imported = PRODUCT.network("importVpn", file=file, files=[])
    review = imported["review"]
    check(not any(review.get(k) for k in ("refused", "unknown", "missing", "problems")),
          f"the lab's profile is not accepted: {json.dumps(review)[:600]}")
    spec = {"name": imported["name"], "kind": "openvpn", "openvpn": imported["openvpn"]}
    answers = {}
    if "auth-user-pass" in text:
        spec["username"] = a["user"]
        answers = base_answers()
    if routing:
        spec["openvpn"]["routing"] = routing
    if mode == "encrypted-key":
        answers["passphrase"] = a["keyPassphrase"]
    if mode == "static-challenge":
        answers["code"] = lambda: lab.one_time_code(a["totp"])
    if mode == "dynamic-challenge":
        answers["code"] = a["code"]
    return PRODUCT.save(spec, **{"import": {"file": file, "files": []}}), answers


def network_of(backend, mode):
    if backend == "ocserv":
        return f"10.71.{OCSERV['password' if mode == 'non-ascii-password' else mode] - 4430}."
    return f"10.72.{OPENVPN[mode] - 1190}."


def server_of(backend, mode):
    mode = {"encrypted-key": "certificate", "non-ascii-password": "password"}.get(mode, mode)
    return f"{backend}-{mode}"


# --- a tunnel --------------------------------------------------------------


class Tunnel:
    """One connection that is proven to carry traffic, and to leave nothing behind."""

    def __init__(self, backend, mode, routing=None, group="", full=None, answers=None, seconds=45):
        self.backend, self.network = backend, network_of(backend, mode)
        self.server = server_of(backend, mode)
        self.full = mode == "full-tunnel" if full is None and backend == "ocserv" else full
        if self.full is None:
            # An imported profile starts with "all traffic" on Linux (section 4.4).
            self.full = routing != "vpn-only"
        global SERVER
        SERVER = self.server
        self.saved = lab.before()
        if backend == "ocserv":
            self.row, self.answers = ocserv(mode, group)
        else:
            self.row, self.answers = openvpn(mode, routing)
        self.answers.update(answers or {})
        began = time.monotonic()
        PRODUCT.connect(self.row)
        self.status, self.asked, _ = PRODUCT.drive(self.answers, seconds=seconds)
        self.prove()
        self.usable = time.monotonic() - began

    def prove(self):
        lab.through(self.network, self.full, True)

    def check_status(self):
        status = PRODUCT.vpn()
        check(status["stage"] == "connected", f"not connected: {describe(status)}")
        check(str(status.get("address", "")).startswith(self.network),
              f"the status shows the address {status.get('address')}, not one of {self.network}0/24")
        server = str(status.get("server", ""))
        check("vpn-server" in server or f"{PREFIX}.10" in server, f"the status shows the server {server!r}")
        return status

    def down(self):
        began = time.monotonic()
        PRODUCT.disconnect(self.row)
        lab.restored(self.saved)
        # NetworkManager's plugin ends the client a moment after the tunnel is gone.
        wait_for("the VPN client to end", lambda: not pids(*CLIENTS), 10)
        return time.monotonic() - began

    def finish(self, extra=""):
        self.check_status()
        status_routing = PRODUCT.vpn().get("routing")
        down = self.down()
        return (f"{'full' if self.full else 'split'} tunnel from {self.network}0/24, usable "
                f"{self.usable:.1f} s, restored {down:.1f} s, asked {self.asked}, routing shown "
                f"{status_routing}{', ' + extra if extra else ''}")


def ensure_routing(expected):
    """The row reads the routes again every few seconds."""
    wait_for(f"routing {expected} in the status",
             lambda: str(PRODUCT.vpn().get("routing", "")).startswith(expected), 12)


def plain(backend, mode, expect=(), **options):
    tunnel = Tunnel(backend, mode, **options)
    for what in expect:
        check(any(what in asked.split("+") for asked in tunnel.asked),
              f"{what} was not asked for: {tunnel.asked}")
    return tunnel.finish()


def error_case(row, answers, code, seconds, since="answer"):
    """The attempt must end with exactly this code, so many seconds after the
    last answer, or after the request to connect if nothing was asked."""
    began = time.monotonic()
    PRODUCT.connect(row)
    status, asked, last = PRODUCT.drive(answers, stages=ENDED, seconds=seconds + 20,
                                        ended=("connected",))
    taken = time.monotonic() - (last if asked and since == "answer" else began)
    error = status.get("error") or {}
    check(error.get("code") == code, f"ended as {describe(status)}, not `{code}`; asked {asked}")
    check(taken < seconds, f"`{code}` took {taken:.1f} s, over {seconds} s")
    return asked, f"{code} in {taken:.1f} s, asked {asked}"


# --- the cases ---------------------------------------------------------------


def ocserv_wrong_password():
    saved = lab.before()
    row, _ = ocserv("password")
    wrong = {"password": "wrong-" + os.urandom(4).hex()}
    _, detail = error_case(row, wrong, "rejected", 10)
    check(lab.snapshot() == saved, "the network changed although the sign-in failed")
    return detail


def ocserv_group():
    tunnel = Tunnel("ocserv", "group")
    check("group" in tunnel.asked, f"the group was not offered: {tunnel.asked}")
    return tunnel.finish(f"offered {tunnel.answers['offered']}")


def ocserv_unknown_group():
    tunnel = Tunnel("ocserv", "group", group="nosuch")
    check("group" in tunnel.asked, f"the group was not asked again: {tunnel.asked}")
    saved = PRODUCT.rows()[0]["profile"]["spec"].get("group")
    check(saved and saved != "nosuch", f"the chosen group is not saved: {saved!r}")
    return tunnel.finish(f"offered {tunnel.answers['offered']}, saved group {saved!r}")


def ocserv_certificate():
    tunnel = Tunnel("ocserv", "certificate")
    check(set(tunnel.asked) <= {"certificate"}, f"a certificate-only sign-in asked {tunnel.asked}")
    return tunnel.finish()


def ocserv_banner():
    """Two banners must not be read as a browser sign-in or as another question."""
    tunnel = Tunnel("ocserv", "banner")
    check(sorted(tunnel.asked) == ["certificate", "password"],
          f"with banners the sign-in asked {tunnel.asked}, not the certificate and the password")
    return tunnel.finish()


def openvpn_wrong_password():
    saved = lab.before()
    row, _ = openvpn("password")
    before = count("openvpn-password", REFUSED)
    wrong = {"password": "wrong-" + os.urandom(4).hex(), "username": account()["user"]}
    asked, detail = error_case(row, wrong, "rejected", 30)
    # Time for a retry that must not come.
    time.sleep(8)
    sent = count("openvpn-password", REFUSED) - before
    check(sent == 1, f"the server refused the password {sent} times, not once")
    check(lab.snapshot() == saved, "the network changed although the sign-in failed")
    return detail + ", sent once"


def openvpn_static_challenge():
    before = count("openvpn-static-challenge", REFUSED)
    tunnel = Tunnel("openvpn", "static-challenge")
    check("code" in "+".join(tunnel.asked).split("+"), f"the code was not asked for: {tunnel.asked}")
    check(count("openvpn-static-challenge", REFUSED) == before,
          "the password was sent without the code first")
    return tunnel.finish()


def openvpn_dynamic_challenge():
    release = Path("/etc/os-release").read_text()
    if "VERSION_CODENAME=bookworm" not in release:
        return plain("openvpn", "dynamic-challenge", expect=("code",))
    saved = lab.before()
    row, answers = openvpn("dynamic-challenge")
    _, detail = error_case(row, answers, "challenge-unsupported", 30)
    wait_for("the unchanged network", lambda: lab.snapshot() == saved, 10)
    return detail


def split_routing(routing):
    tunnel = Tunnel("openvpn", "certificate", routing=routing)
    ensure_routing("all" if routing == "all" else "vpn-only")
    default = run("ip", "-4", "route", "get", lab.OUTSIDE).stdout
    through_tunnel = " dev tun" in default
    check(through_tunnel == (routing == "all"), f"routing {routing}, but the default route is: {default}")
    return tunnel.finish(f"default route {'is the tunnel' if through_tunnel else 'stays'}")


def full_tunnel(backend):
    tunnel = Tunnel(backend, "full-tunnel")
    ensure_routing("all")
    route = run("ip", "-4", "route", "get", "192.0.2.77").stdout
    check(f"{PREFIX}.254" not in route, f"an address of the internet still goes past the tunnel: {route}")
    return tunnel.finish()


def http_case(backend):
    tunnel = Tunnel(backend, "password")
    by_address, by_name = lab.fetch(lab.INTERNAL, 2), lab.fetch("web.lab.internal", 2)
    check(by_address and by_name and by_name["to"] == lab.INTERNAL, f"{by_address} {by_name}")
    check(by_name["from"].startswith(tunnel.network), f"by name it came from {by_name['from']}")
    return tunnel.finish("HTTP by address and name")


def status_case(backend):
    tunnel = Tunnel(backend, "password")
    status = tunnel.check_status()
    check(isinstance(status.get("since"), int) and abs(time.time() * 1000 - status["since"]) < 60_000,
          f"connected since {status.get('since')}")

    def counted():
        now = PRODUCT.vpn()
        return now if now.get("bytesIn") and now.get("bytesOut") else None

    first = wait_for("byte counters", counted, 12)

    def grown():
        for _ in range(5):
            lab.fetch(lab.INTERNAL, 0.5)
        now = PRODUCT.vpn()
        return now if (now.get("bytesIn", 0) > first["bytesIn"] + 500
                       and now.get("bytesOut", 0) > first["bytesOut"] + 500) else None

    last = wait_for("growing byte counters", grown, 15)
    return tunnel.finish(f"address {status['address']}, server {status['server']}, bytes "
                         f"{first['bytesIn']}/{first['bytesOut']} then {last['bytesIn']}/{last['bytesOut']}")


def restore_case(backend):
    tunnel = Tunnel(backend, "password")
    during = lab.snapshot()
    check(during != tunnel.saved, "the tunnel changed nothing, so the restore shows nothing")
    return tunnel.finish("addresses, routes, rules and resolv.conf identical")


def app_killed(backend):
    tunnel = Tunnel(backend, "password")
    check(pids(*CLIENTS), "no VPN client runs")
    PRODUCT.kill()
    taken = lab.restored(tunnel.saved)
    wait_for("the VPN client to end", lambda: not pids(*CLIENTS), 10)
    return f"kill -9 of the product: network restored in {taken:.1f} s, client ended"


def watch(seconds, until=None):
    """The stages seen, with traffic going so that an outage can be noticed."""
    seen, end = [], time.monotonic() + seconds
    while time.monotonic() < end:
        lab.fetch(lab.INTERNAL, 0.3)
        vpn = PRODUCT.vpn()
        if not seen or seen[-1] != vpn["stage"]:
            seen.append(vpn["stage"])
        if until and until():
            break
        time.sleep(0.2)
    return seen


def interface(network):
    for line in run("ip", "-4", "-o", "addr", "show").stdout.splitlines():
        if f"inet {network}" in line:
            name = line.split()[1]
            return name, Path(f"/sys/class/net/{name}/ifindex").read_text().strip()
    return None


def server_paused(backend):
    tunnel = Tunnel(backend, "password")
    device, connections = interface(tunnel.network), count(tunnel.server, CONNECTIONS[backend])
    check(device, "no interface has the tunnel address")
    began = time.monotonic()
    control("pause", tunnel.server, seconds=PAUSE)
    time.sleep(3)
    check(lab.fetch(lab.INTERNAL, 2) is None, "the paused server still answers")
    noticed = []

    def reconnecting():
        if not noticed and PRODUCT.vpn()["stage"] == "reconnecting":
            noticed.append(time.monotonic() - began)

    during = watch(PAUSE - (time.monotonic() - began), reconnecting)
    after = watch(45, lambda: lab.fetch(lab.INTERNAL, 0.5) is not None and PRODUCT.vpn()["stage"] == "connected")
    stages = f"during {during}, after {after}"
    check("reconnecting" in during, f"Reconnecting was not shown in {PAUSE} s of silence: {stages}")
    tunnel.prove()
    check(PRODUCT.vpn()["stage"] == "connected", f"not connected again: {describe(PRODUCT.vpn())}; {stages}")
    check(interface(tunnel.network) == device,
          f"the tunnel did not survive: interface {device} became {interface(tunnel.network)}; {stages}")
    new = count(tunnel.server, CONNECTIONS[backend]) - connections
    return tunnel.finish(f"Reconnecting after {sum(noticed):.1f} s, {stages}, same interface {device[0]}, {new} new connections on the server")


def recovered(tunnel, sign_ins, seconds, what):
    """Until the server has a new session and traffic passes again. Every question
    on the way is answered, and returned: a silent reconnect asks none."""
    backend, asked, seen = tunnel.backend, [], []
    end = time.monotonic() + seconds
    while True:
        lab.fetch(lab.INTERNAL, 0.3)
        reply = PRODUCT.status()
        vpn = reply.get("vpn") or {"stage": "off"}
        if not seen or seen[-1] != describe(vpn):
            seen.append(describe(vpn))
        for prompt in reply.get("prompts", []):
            asked.append(prompt["kind"])
        check(not asked, f"after {what} the product asks {asked} instead of reconnecting: {seen}")
        check(vpn["stage"] not in (*ENDED, "off"), f"after {what} the product gave up: {seen}")
        if (vpn["stage"] == "connected" and count(tunnel.server, CONNECTIONS[backend]) > sign_ins
                and lab.fetch(lab.INTERNAL, 0.5)):
            tunnel.prove()
            return seen
        check(time.monotonic() < end, f"no new tunnel {seconds} s after {what}: {seen}")
        time.sleep(0.3)


def client_killed(backend):
    tunnel = Tunnel(backend, "password")
    old = pids(*CLIENTS)
    check(old, "no VPN client runs")
    sign_ins = count(tunnel.server, CONNECTIONS[backend])
    passwords = count(tunnel.server, PASSWORD_SIGN_IN) if backend == "ocserv" else 0
    for pid in old:
        os.kill(pid, signal.SIGKILL)
    wait_for("the client to end", lambda: not set(old) & set(pids(*CLIENTS)), 5)
    if backend == "ocserv":
        # The server's session goes on, so only the client and the traffic tell.
        seen = []

        def back():
            vpn = PRODUCT.vpn()
            if not seen or seen[-1] != describe(vpn):
                seen.append(describe(vpn))
            check(not PRODUCT.status().get("prompts"), f"asked again instead of reconnecting: {seen}")
            check(vpn["stage"] not in (*ENDED, "off"), f"gave up: {seen}")
            return vpn["stage"] == "connected" and set(pids("openconnect")) - set(old) and lab.fetch(lab.INTERNAL, 0.5)

        wait_for("a new client with traffic", back, 60)
        tunnel.prove()
        new = count(tunnel.server, PASSWORD_SIGN_IN) - passwords
        check(new == 0, f"reconnected, but with {new} new sign-ins; stages {seen}")
        return tunnel.finish(f"reconnected without a new sign-in, stages {seen}")
    seen = recovered(tunnel, sign_ins, 60, "the client was killed")
    check(set(pids(*CLIENTS)) - set(old), "no new client process")
    return tunnel.finish(f"reconnected, stages {seen}")


def client_process(old):
    return "the same client process" if old & set(pids(*CLIENTS)) else "a new client process"


def server_restarted(backend):
    tunnel = Tunnel(backend, "password")
    sign_ins, old = count(tunnel.server, CONNECTIONS[backend]), set(pids(*CLIENTS))
    if backend == "ocserv":
        control("restart", tunnel.server)
        seen = recovered(tunnel, sign_ins, 120, "a server restart")
    else:
        # OpenVPN's client comes back from a short restart by itself, unseen by
        # the product. So the server stays down longer than Linux needs to notice.
        with ThreadPoolExecutor(1) as pool:
            restart = pool.submit(control, "restart", tunnel.server, PAUSE + 30, down=PAUSE)
            during = watch(PAUSE)
            seen = recovered(tunnel, sign_ins, 120, "a server restart")
            restart.result()
        check("reconnecting" in during, f"Reconnecting was not shown while the server was down "
              f"for {PAUSE} s: during {during}, after {seen}")
        seen = [f"while down {during}", *seen]
    return tunnel.finish(f"reconnected, {client_process(old)}, stages {seen}")


def session_kicked(backend):
    tunnel = Tunnel(backend, "password")
    sign_ins, old = count(tunnel.server, CONNECTIONS[backend]), set(pids(*CLIENTS))
    reply = control("kick", tunnel.server, user=account()["user"])
    seen = recovered(tunnel, sign_ins, 90, "the server ended the session")
    return tunnel.finish(f"server: {reply.strip()[:80]}; reconnected, {client_process(old)}, stages {seen}")


def switch(first, second):
    mode = {"ocserv": "password", "openvpn": "password"}
    one = Tunnel(first, mode[first])
    make = ocserv if second == "ocserv" else openvpn
    row, answers = make(mode[second])
    profile = row["profile"]
    refused = PRODUCT.network("connect", 409, id=profile["id"], revision=profile["revision"])
    check(refused.get("code") == "vpn-active" and refused.get("id") == one.row["profile"]["id"],
          f"a second VPN: {refused}")
    one.prove()
    other = network_of(second, mode[second])
    both, stop, samples = [], threading.Event(), []

    def sample():
        while not stop.is_set():
            text = subprocess.run(["ip", "-4", "-o", "addr", "show"], capture_output=True, text=True).stdout
            has = (f"inet {one.network}" in text, f"inet {other}" in text)
            samples.append(has)
            if all(has):
                both.append(text)
            time.sleep(0.02)

    sampler = threading.Thread(target=sample)
    sampler.start()
    try:
        PRODUCT.connect(row, replace=True)
        PRODUCT.drive(answers)
        lab.through(other, second == "openvpn", True)
    finally:
        stop.set()
        sampler.join()
    check(not both, f"both tunnels were up at once: {both[:1]}")
    check((True, False) in samples or (False, False) in samples, "nothing was sampled before the second")
    check(PRODUCT.vpn()["id"] == profile["id"], "the status is not of the second VPN")
    PRODUCT.disconnect(row)
    lab.restored(one.saved)
    return f"409 vpn-active, then switched; {len(samples)} samples, never both addresses"


def permission_denied():
    rule = Path("/etc/polkit-1/rules.d/10-lab.rules")
    saved = lab.before()
    rule.unlink()
    try:
        lab.polkit()
        refused = wait_for("the refusal", lambda: lab.permission() not in (None, "yes") and lab.permission(), 10)
        row, answers = openvpn("certificate")
        mark = NM_LOG.stat().st_size
        _, detail = error_case(row, answers, "permission", 15)
        since = NM_LOG.read_bytes()[mark:].decode(errors="replace")
        calls = [line for line in since.splitlines() if re.search(r'op="connection-(add-)?activate"', line)]
        check(not calls, f"NetworkManager was asked to activate: {calls[:2]}")
        check(lab.snapshot() == saved, "the network changed")
    finally:
        rule.write_text(lab.RULE)
        rule.chmod(0o644)
        lab.polkit()
        wait_for("the polkit rule", lambda: lab.permission() == "yes", 10)
    return f"{detail}, polkit says {refused}, no activation in NetworkManager's log"


def browser_sign_in():
    stub, mark = Path("/usr/bin/xdg-open"), Path("/tmp/browser-started")
    check(not stub.exists(), "this image has a real xdg-open")
    stub.write_text(f"#!/bin/sh\ntouch {mark}\n")
    stub.chmod(0o755)
    saved = lab.before()
    try:
        row = openconnect_profile("vpn-server:4450", account()["user"])
        _, detail = error_case(row, base_answers(), "sso-unsupported", 5, since="connect")
        time.sleep(1)
        check(not mark.exists(), "a browser was started")
        check(not pids("openconnect"), "openconnect still waits for the browser")
        check(lab.snapshot() == saved, "the network changed")
    finally:
        stub.unlink()
        mark.unlink(missing_ok=True)
    return detail + ", no browser started, no client left"


def sign_in_only(protocol):
    """OpenConnect's fake gateway: the sign-in gives a session, there is no tunnel.
    The session is proven by NetworkManager being asked to start a tunnel with it.
    The driver also looks for the sign-in in the fake's log."""
    server = f"vpn-fakes:{lab.FAKES[protocol]}"
    # Resets the fake to its defaults; without it they fail on the first request.
    run("python3", "-c", "import ssl,sys,urllib.request as u;"
        "c=ssl._create_unverified_context();"
        "u.build_opener(u.ProxyHandler({}),u.HTTPSHandler(context=c)).open(sys.argv[1],b'',timeout=5)",
        f"https://{server}/CONFIGURE")
    saved = lab.before()
    row = openconnect_profile(server, account()["user"], protocol=protocol)
    mark = NM_LOG.stat().st_size
    PRODUCT.connect(row)
    answers = base_answers(group="gateway")
    status, asked, _ = PRODUCT.drive(answers, stages=(*ENDED, "connected"), seconds=60)
    since = NM_LOG.read_bytes()[mark:].decode(errors="replace")
    check(re.search(r'op="connection-add-activate"|vpn\[[^]]*openconnect', since),
          f"the sign-in gave no session for NetworkManager: {describe(status)}, asked {asked}")
    error = (status.get("error") or {}).get("code")
    check(error != "rejected", f"the sign-in was rejected: {describe(status)}")
    check(lab.fetch(lab.INTERNAL, 0.5) is None, "a tunnel to a fake gateway?")
    if status["stage"] == "connected":
        PRODUCT.disconnect(row)
    lab.restored(saved)
    return f"sign-in only: asked {asked}, NetworkManager activation, then {describe(status)}"


def secrets_in(data, wanted):
    return sorted({name for name, value in wanted.items() if value in data})


def no_secrets_left():
    a = account()
    used = {"totp secret": a["totp"], "password": a["password"], "non-ASCII password": a["nonAsciiPassword"],
            "key passphrase": a["keyPassphrase"], "dynamic code answer": "CRV1::state42::",
            "session cookie": "webvpn=", "static challenge answer": "SCRV1:"}
    for file in ("client.key", "client-encrypted.key", "tls-crypt.key", "tls-crypt-v2-client.key"):
        lines = (SHARE / file).read_text().splitlines()
        used[f"a line of {file}"] = lines[len(lines) // 2]
    wanted = {name: value.encode() for name, value in used.items()}
    began = time.time() - 1
    codes, found, command_lines = [], [], set()

    def one_time():
        codes.append(lab.one_time_code(a["totp"]))
        return codes[-1]

    def arguments():
        """Keeps every command line, to be searched once the cookies are known."""
        for folder in Path("/proc").glob("[0-9]*"):
            with contextlib.suppress(OSError):
                if int(folder.name) != os.getpid():
                    command_lines.add((folder / "cmdline").read_bytes())

    stop = threading.Event()

    def watch_arguments():
        while not stop.is_set():
            arguments()
            time.sleep(0.05)

    # The session cookies, which only NetworkManager's request for secrets shows.
    # Read from a pipe: they are never written to a file.
    monitor = subprocess.Popen(["dbus-monitor", "--system"], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
    heard = []
    listener = threading.Thread(target=lambda: heard.extend(iter(lambda: monitor.stdout.read1(65536), b"")))
    listener.start()
    watcher = threading.Thread(target=watch_arguments)
    watcher.start()
    ran = []
    try:
        for backend, mode in (("ocserv", "password"), ("ocserv", "non-ascii-password"),
                              ("ocserv", "one-time-code"), ("ocserv", "certificate-password"),
                              ("openvpn", "password"), ("openvpn", "encrypted-key"),
                              ("openvpn", "static-challenge"), ("openvpn", "tls-crypt"),
                              ("openvpn", "tls-crypt-v2"), ("openvpn", "dynamic-challenge")):
            # "remember" also sends the password to the keyring.
            answers = {"remember": True}
            if mode in ("one-time-code", "static-challenge"):
                answers["code"] = one_time
            if mode == "dynamic-challenge":
                codes.append(a["code"])
                if "VERSION_CODENAME=bookworm" in Path("/etc/os-release").read_text():
                    # Its plugin cannot answer, so there is no tunnel: the attempt only.
                    saved = lab.before()
                    row, typed = openvpn(mode)
                    error_case(row, {**typed, **answers}, "challenge-unsupported", 30)
                    wait_for("the unchanged network", lambda: lab.snapshot() == saved, 10)
                    ran.append(f"{backend}-{mode} (refused)")
                    continue
            tunnel = Tunnel(backend, mode, answers=answers)
            tunnel.down()
            ran.append(f"{backend}-{mode}")
    finally:
        stop.set()
        watcher.join()
        monitor.kill()
        monitor.wait()
        listener.join()
    cookies = set(re.findall(rb'string "cookie"\s+(?:variant\s+)?string "([^"]{16,})"', b"".join(heard)))
    check(cookies, "no session cookie was seen on the bus, so none could be looked for")
    wanted |= {f"session cookie {number}": value for number, value in enumerate(cookies)}
    # The searches must be able to find something: a planted argument and file.
    def in_arguments():
        return [f"{name} in the arguments of a process" for line in command_lines
                for name in secrets_in(line, wanted)]

    found += in_arguments()
    searched_lines = len(command_lines)
    command_lines.clear()
    planted = subprocess.Popen(["sh", "-c", "sleep 2", a["password"]])
    time.sleep(0.2)
    arguments()
    planted.kill()
    planted.wait()
    check(in_arguments(), "the search of the arguments finds nothing")
    canary = Path("/tmp/lab-canary")
    canary.write_text(a["password"])
    PRODUCT.close()
    # The one-time codes are six digits, which other files hold by chance: looked
    # for in the logs of the product and of NetworkManager only.
    for name, path in (("the product's", PRODUCT.output), ("NetworkManager's", NM_LOG)):
        log = path.read_text(errors="replace")
        found += [f"a one-time code in {name} log" for code in codes if re.search(rf"\b{code}\b", log)]
    searched = 0
    for folder, folders, files in os.walk("/"):
        # The lab's own accounts and keys are in /run/lab.
        folders[:] = [f for f in folders if os.path.join(folder, f) not in
                      ("/proc", "/sys", "/dev", "/run/lab", "/lab", "/opt", "/usr")]
        for file in files:
            path = Path(folder, file)
            with contextlib.suppress(OSError):
                state = path.lstat()
                if not path.is_file() or path.is_symlink():
                    continue
                if state.st_ctime < began and not str(path).startswith(("/run/NetworkManager", "/tmp/product")):
                    continue
                data = path.read_bytes()
                searched += 1
                found += [f"{name} in {path}" for name in secrets_in(data, wanted)]
    canary.unlink()
    planted_file = f"password in {canary}"
    check(planted_file in found, "the search of the files finds nothing")
    found = [line for line in found if line != planted_file]
    check(searched and any(PRODUCT.folder.glob("hosts.sqlite3*")), "nothing was searched")
    check(not found, "secrets left: " + "; ".join(sorted(set(found))))
    return (f"after {len(ran)} connections ({', '.join(ran)}): none of {len(wanted)} secrets or markers "
            f"({len(cookies)} real session cookies) in {searched_lines} process command lines or "
            f"{searched} files (logs, database, /run/NetworkManager, files changed meanwhile), and none "
            f"of {len(codes)} codes in the logs of the product or NetworkManager")


CASES = {
    "ocserv-password": lambda: plain("ocserv", "password", expect=("password",)),
    "ocserv-wrong-password": ocserv_wrong_password,
    "ocserv-one-time-code": lambda: plain("ocserv", "one-time-code", expect=("code",)),
    "ocserv-group": ocserv_group,
    "ocserv-unknown-group": ocserv_unknown_group,
    "ocserv-certificate": ocserv_certificate,
    "ocserv-certificate-password": lambda: plain("ocserv", "certificate-password", expect=("password",)),
    "ocserv-full-tunnel": lambda: full_tunnel("ocserv"),
    "ocserv-banner": ocserv_banner,
    "ocserv-non-ascii-password": lambda: plain("ocserv", "non-ascii-password", expect=("password",)),
    "openvpn-certificate": lambda: plain("openvpn", "certificate"),
    "openvpn-encrypted-key": lambda: plain("openvpn", "encrypted-key", expect=("passphrase",)),
    "openvpn-password": lambda: plain("openvpn", "password", expect=("password",)),
    "openvpn-wrong-password": openvpn_wrong_password,
    "openvpn-tls-crypt": lambda: plain("openvpn", "tls-crypt"),
    "openvpn-tls-crypt-v2": lambda: plain("openvpn", "tls-crypt-v2"),
    "openvpn-static-challenge": openvpn_static_challenge,
    "openvpn-dynamic-challenge": openvpn_dynamic_challenge,
    "openvpn-udp": lambda: plain("openvpn", "certificate"),
    "openvpn-tcp": lambda: plain("openvpn", "tcp", expect=("password",)),
    "openvpn-full-tunnel": lambda: full_tunnel("openvpn"),
    "openvpn-split-routing-all": lambda: split_routing("all"),
    "openvpn-split-routing-vpn-only": lambda: split_routing("vpn-only"),
    "switch-ocserv-to-openvpn": lambda: switch("ocserv", "openvpn"),
    "switch-openvpn-to-ocserv": lambda: switch("openvpn", "ocserv"),
    "permission-denied": permission_denied,
    "browser-sign-in": browser_sign_in,
    "no-secrets-left": no_secrets_left,
}
for protocol, name in (("gp", "globalprotect"), ("fortinet", "fortinet"), ("f5", "f5"), ("nc", "nc")):
    CASES[f"sign-in-{name}"] = lambda protocol=protocol: sign_in_only(protocol)
for backend in ("ocserv", "openvpn"):
    for what, function in (("http", http_case), ("status", status_case), ("restore", restore_case),
                           ("app-killed", app_killed), ("server-paused", server_paused),
                           ("client-killed", client_killed), ("server-restarted", server_restarted),
                           ("session-kicked", session_kicked)):
        CASES[f"{backend}-{what}"] = lambda backend=backend, function=function: function(backend)


def main():
    global PRODUCT
    name = sys.argv[1]
    # Of an earlier case; the driver would keep it as this one's.
    Path("/tmp/product.log").unlink(missing_ok=True)
    try:
        lab.networkmanager()
        PRODUCT = Product()
        try:
            print(CASES[name]())
        except BaseException:
            # The whole log: the folder goes, and the driver keeps this copy.
            with contextlib.suppress(OSError):
                Path("/tmp/product.log").write_text(PRODUCT.log())
            raise
        finally:
            PRODUCT.close()
    except (Failure, subprocess.TimeoutExpired, OSError, KeyError, StopIteration) as error:
        print(f"{type(error).__name__ if not isinstance(error, Failure) else ''} {error}".strip(),
              file=sys.stderr)
        if PRODUCT:
            print("product log:\n  " + "\n  ".join(PRODUCT.log().splitlines()[-30:]), file=sys.stderr)
            print(f"last status: {json.dumps(PRODUCT.last)}", file=sys.stderr)
        if SERVER:
            with contextlib.suppress(Failure, OSError):
                print(f"log of {SERVER}:\n  " + "\n  ".join(control("log", SERVER).splitlines()[-15:]),
                      file=sys.stderr)
        return 1
    finally:
        if PRODUCT:
            shutil.rmtree(PRODUCT.folder, ignore_errors=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
