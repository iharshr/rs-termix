#!/usr/bin/env python3
"""The client half of the lab's self-checks. Usage: lab.py ACTION [MODE]

Runs as root in the client container. Each action prints one line of details and
exits 0, or prints the reason on stderr and exits 1. Standard library only.
"""
from base64 import b64encode
import contextlib
import hashlib
import hmac
import json
import os
from pathlib import Path
import shlex
import signal
import struct
import subprocess
import sys
import time
import urllib.request

SHARE = Path("/run/lab/share")
PREFIX = os.environ["LAB_PREFIX"]
OWN, GATEWAY = f"{PREFIX}.20", f"{PREFIX}.254"
INTERNAL, OUTSIDE = "10.66.0.1", "203.0.113.1"
RESOLV = Path("/etc/resolv.conf")
LOG = Path("/tmp/lab-client.log")
ENV = dict(os.environ, LC_ALL="C")
# How long vpnc-script may take before the client is ended anyway.
SCRIPT_SECONDS = 10
FAKES = {"gp": 4501, "fortinet": 4502, "f5": 4503, "nc": 4504}


class Failure(Exception):
    pass


def check(condition, message):
    if not condition:
        raise Failure(message)


def run(*args, data=None, seconds=30, ok=True, user=None):
    # As an ordinary user: no root groups, and no way back.
    who = {"user": user, "group": user, "extra_groups": []} if user else {}
    done = subprocess.run([str(a) for a in args], input=data, capture_output=True, text=True,
                          timeout=seconds, env=ENV, **who)
    check(not ok or done.returncode == 0,
          f"{args[0]} {args[1] if len(args) > 1 else ''} failed ({done.returncode}): {done.stderr[-800:]}")
    return done


def wait_for(what, condition, seconds=20):
    deadline = time.monotonic() + seconds
    while not (value := condition()):
        check(time.monotonic() < deadline, f"timed out waiting for {what}")
        time.sleep(0.05)
    return value


def account():
    return json.loads((SHARE / "accounts.json").read_text())


def one_time_code(secret, steps=0):
    """The code of now, or of so many 30 s steps later."""
    step = int(time.time()) // 30 + steps
    digest = hmac.new(bytes.fromhex(secret), struct.pack(">Q", step), hashlib.sha1).digest()
    at = digest[-1] & 15
    return f"{(struct.unpack('>I', digest[at:at + 4])[0] & 0x7FFFFFFF) % 10**6:06}"


def arguments(name):
    """The command lines of the running programs whose name starts so."""
    found = []
    for folder in Path("/proc").glob("[0-9]*"):
        with contextlib.suppress(OSError):
            if (folder / "comm").read_text().startswith(name):
                line = (folder / "cmdline").read_bytes().decode(errors="replace")
                if line:  # empty for a zombie
                    found.append(line.rstrip("\0").split("\0"))
    return found


# --- what a tunnel must do and undo ----------------------------------------


def snapshot():
    """Addresses, routes, rules and DNS. An unused DOWN device has no address: the
    NetworkManager OpenConnect plugin leaves its vpn0 behind and reuses it."""
    parts = [run("ip", "-4", "-o", *what).stdout for what in
             (("addr", "show"), ("route", "show"), ("rule", "show"))]
    return "\n".join([*parts, RESOLV.read_text()])


def fetch(host, seconds=1):
    """The server's answer, or None. Never through a proxy."""
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    try:
        with opener.open(f"http://{host}:8080/", timeout=seconds) as reply:
            answer = json.loads(reply.read(1000))
    except (OSError, ValueError):
        return None
    return answer if answer.get("lab") == "rs-termix" else None


def before():
    check(fetch(INTERNAL) is None, "the internal server answers without a tunnel")
    outside = fetch(OUTSIDE)
    check(outside and outside["from"] == OWN, f"the outside address is not reached directly: {outside}")
    return snapshot()


def through(network, full, dns, alive=lambda: None):
    def answered():
        alive()
        # Under the 1 s of a TCP retransmission: a connection begun before the route
        # changed would go on through the tunnel, but from the address of eth0.
        return fetch(INTERNAL, 0.5)

    inside = wait_for("HTTP through the tunnel", answered)
    check(inside["from"].startswith(network), f"HTTP came from {inside['from']}, not from {network}0/24")
    if dns:
        # The resolver is set a moment after the route.
        named = wait_for("HTTP by name", lambda: fetch("web.lab.internal", 0.5), 10)
        check(named["to"] == INTERNAL, f"the name led to {named['to']}")
    outside = fetch(OUTSIDE)
    expected = inside["from"] if full else OWN
    check(outside and outside["from"] == expected,
          f"other traffic should come from {expected}: {outside}")


def restored(saved):
    """Returns the seconds it took."""
    began = time.monotonic()
    try:
        wait_for("the restored network", lambda: snapshot() == saved, 10)
    except Failure:
        raise Failure(f"not restored\n--- before\n{saved}\n--- after\n{snapshot()}") from None
    taken = time.monotonic() - began
    check(fetch(INTERNAL) is None, "the internal server still answers after disconnecting")
    return taken


def tunnel(network, full, dns, start, stop, alive=lambda: None):
    saved = before()
    began = time.monotonic()
    try:
        start()
        through(network, full, dns, alive)
        usable = time.monotonic() - began
    except BaseException:
        with contextlib.suppress(Failure, subprocess.TimeoutExpired):
            stop()
        raise
    began = time.monotonic()
    stop()
    ended = time.monotonic() - began
    stopped = ended + restored(saved)
    names = "by address and name" if dns else "by address"
    return (f"HTTP {names}, {'full' if full else 'split'} tunnel, usable {usable:.2f} s, "
            f"restored {stopped:.2f} s")


class Client:
    """A foreground VPN client whose output goes to LOG."""

    def __init__(self):
        self.process = None

    def start(self, args, data=None):
        with open(LOG, "wb") as log:
            self.process = subprocess.Popen([str(a) for a in args], stdin=subprocess.PIPE, stdout=log,
                                            stderr=subprocess.STDOUT, env=ENV)
        self.process.stdin.write((data or "").encode())
        self.process.stdin.close()

    def alive(self):
        check(self.process.poll() is None,
              f"the client exited with {self.process.returncode}: {LOG.read_text(errors='replace')[-1500:]}")

    def stop(self, number):
        if self.process and self.process.poll() is None:
            self.process.send_signal(number)
            try:
                self.process.wait(10)
            except subprocess.TimeoutExpired:
                self.process.kill()
                self.process.wait()
                raise Failure("the client did not stop") from None


# --- openconnect -----------------------------------------------------------


def sign_in(server, *lines, args=(), user=None, protocol="anyconnect"):
    """First phase: returns the session as a dict, or None with the output in LOG."""
    # A gateway can make openconnect run xdg-open; only a dead path prevents it.
    done = run("openconnect", "--authenticate", f"--protocol={protocol}",
               "--external-browser=/nonexistent", "--cafile", SHARE / "ca.crt",
               *(("--user", user) if user else ()), *args, "--", server,
               data="".join(f"{line}\n" for line in lines), ok=False)
    LOG.write_text(done.stderr)
    if done.returncode:
        return None
    pairs = (item.split("=", 1) for item in shlex.split(done.stdout))
    return {key: value for key, value in pairs}


def openconnect_session(mode):
    """Returns (port, network, session) after the sign-in of this mode."""
    a = account()
    port = {"password": 4431, "non-ascii-password": 4431, "one-time-code": 4432, "group": 4433,
            "certificate": 4434, "certificate-password": 4435, "full-tunnel": 4436, "banner": 4437}[mode]
    server = f"vpn-server:{port}"
    user, lines, args = a["user"], [a["password"]], []
    if mode == "non-ascii-password":
        user, lines = a["nonAsciiUser"], [a["nonAsciiPassword"]]
    if mode == "one-time-code":
        lines.append(one_time_code(a["totp"]))
    if mode == "group":
        args = ["--authgroup", "admins"]
    if mode.startswith("certificate"):
        args = ["-c", SHARE / "client.crt", "-k", SHARE / "client.key"]
    if mode == "certificate":
        user, lines = None, []
        check(sign_in(server) is None, "the server let a client in without a certificate")
    else:
        # A process of its own: ocserv also refuses the right password after a
        # wrong one in the same process.
        check(sign_in(server, "wrong", args=args, user=user) is None, "a wrong password was accepted")
        check("Login failed" in LOG.read_text(), f"unexpected refusal: {LOG.read_text()[-500:]}")
    session = sign_in(server, *lines, args=args, user=user)
    check(session, f"sign-in failed: {LOG.read_text()[-1500:]}")
    if mode == "banner":
        check("Authorised users only" in LOG.read_text(), "no banner before the sign-in")
    return port, f"10.71.{port - 4430}.", session


def openconnect(mode):
    port, network, session = openconnect_session(mode)
    client = Client()

    def start():
        # The certificate is needed for the sign-in only, so it is not passed here.
        client.start(["openconnect", "--protocol=anyconnect", "--cookie-on-stdin",
                      "--servercert", session["FINGERPRINT"], "--resolve", session["RESOLVE"],
                      "--interface", "vpn0", session["CONNECT_URL"]], session["COOKIE"])

    def stop():
        # SIGINT while vpnc-script is still connecting leaves resolv.conf on the
        # VPN's DNS server, so let the script finish first. A script that hangs
        # must not keep the client and its routes alive for the next case.
        try:
            wait_for("vpnc-script", lambda: run("pgrep", "-f", "vpnc-script", ok=False).returncode,
                     SCRIPT_SECONDS)
        finally:
            client.stop(signal.SIGINT)

    detail = tunnel(network, mode == "full-tunnel", True, start, stop, client.alive)
    if mode == "banner":
        # The server sends it with the tunnel, and vpnc-script prints it.
        check("Welcome to the lab" in LOG.read_text(errors="replace"), "no banner after the sign-in")
        detail += ", both banners shown"
    return detail


# --- openvpn ---------------------------------------------------------------


def openvpn_version():
    text = run("openvpn", "--version", ok=False).stdout.split()[1]
    return tuple(int(part) for part in text.split(".")[:2])


def openvpn(mode):
    a = account()
    port = {"certificate": 1194, "encrypted-key": 1194, "password": 1195, "tls-crypt": 1196,
            "static-challenge": 1197, "tcp": 1198, "full-tunnel": 1199, "dynamic-challenge": 1200,
            "tls-crypt-v2": 1201}[mode]
    text = (SHARE / "profiles" / f"{mode}.ovpn").read_text()
    profile, login, phrase = (Path(f"/run/lab/{name}") for name in ("profile", "login", "phrase"))
    # Without a terminal there is nobody to ask: the response goes in the password.
    profile.write_text("".join(line for line in text.splitlines(True)
                               if not line.startswith("static-challenge")))
    client = Client()

    def start(password=None):
        # --disable-dco, always. Looking for kernel offload (generic netlink family
        # "ovpn" in 2.7, "ovpn-dco-v2" in 2.6) makes the HOST kernel load that
        # module. In a user namespace 2.7 then fails with "Cannot add peer to
        # DCO: Operation not permitted" and reconnects for ever.
        args = ["openvpn", "--config", profile, "--disable-dco", "--connect-retry-max", "1"]
        if password:
            login.write_text(f"{a['user']}\n{password}\n")
            args += ["--auth-user-pass", login]
        if mode == "encrypted-key":
            phrase.write_text(a["keyPassphrase"] + "\n")
            args += ["--askpass", phrase]
        client.start(args)

    def refused(password):
        start(password)
        try:
            wait_for("the refusal", lambda: client.process.poll() is not None, 15)
        finally:
            client.stop(signal.SIGTERM)
        output = LOG.read_text(errors="replace")
        check("AUTH_FAILED" in output, f"unexpected refusal: {output[-1500:]}")
        return output

    password = None
    if "auth-user-pass" in text:
        password = a["password"]
        check("CRV1" not in refused("wrong"), "a wrong password was asked for a code")
    if mode == "static-challenge":
        refused(password)

        def with_code(steps):
            parts = (a["password"], one_time_code(a["totp"], steps))
            return "SCRV1:" + ":".join(b64encode(part.encode()).decode() for part in parts)

        refused(with_code(-3))
        # The code of the step before, as when a step ends during the handshake.
        # Not at the end of a step: the code would be two steps old by then.
        wait_for("a new step", lambda: time.time() % 30 < 20, 15)
        password = with_code(-1)
    if mode == "dynamic-challenge":
        check("CRV1:R,E:state42:" in refused(password), "the server asked no question")
        password = f"CRV1::state42::{a['code']}"
    # 2.6 only reports the pushed DNS server on Linux; 2.7 applies it.
    try:
        return tunnel(f"10.72.{port - 1190}.", mode == "full-tunnel", openvpn_version() >= (2, 7),
                      lambda: start(password), lambda: client.stop(signal.SIGTERM), client.alive)
    finally:
        for path in (profile, login, phrase):
            path.unlink(missing_ok=True)


# --- sign-in only ----------------------------------------------------------


def fake(protocol):
    """OpenConnect's own fake gateway: a session, but never a tunnel."""
    a = account()
    server = f"https://vpn-fakes:{FAKES[protocol]}"
    # Resets the fake to its defaults; without it they fail on the first request.
    run("python3", "-c", "import ssl,sys,urllib.request as u;"
        "c=ssl._create_unverified_context();"
        "u.build_opener(u.ProxyHandler({}),u.HTTPSHandler(context=c)).open(sys.argv[1],b'',timeout=5)",
        f"{server}/CONFIGURE")
    session = sign_in(server, a["password"], user=a["user"], protocol=protocol, args=["--passwd-on-stdin"])
    check(session and session.get("COOKIE"), f"sign-in failed: {LOG.read_text()[-1500:]}")
    return "sign-in only, no tunnel"


def browser():
    """A gateway demands a browser: openconnect must give up and start nothing."""
    # Where openconnect looks for its browser. The stub leaves a mark.
    stub, mark = Path("/usr/bin/xdg-open"), Path("/tmp/browser-started")
    check(not stub.exists(), "this image has a real xdg-open")
    stub.write_text(f"#!/bin/sh\ntouch {mark}\n")
    stub.chmod(0o755)
    client = Client()
    try:
        began = time.monotonic()
        client.start(["openconnect", "--authenticate", "--protocol=anyconnect",
                      "--external-browser=/nonexistent", "--cafile", SHARE / "ca.crt",
                      "--user", account()["user"], "--", "vpn-server:4450"])
        wait_for("the refusal", lambda: "Failed to spawn external browser" in LOG.read_text(errors="replace"), 5)
        taken = time.monotonic() - began
        # It then waits for the browser's answer for ever, so it has to be ended.
        time.sleep(1)
        waits = client.process.poll() is None
        check(not mark.exists(), "openconnect started a browser")
    finally:
        client.stop(signal.SIGTERM)
        stub.unlink()
    return f"recognised in {taken:.2f} s, no browser started, openconnect {'keeps waiting' if waits else 'ends'}"


# --- NetworkManager --------------------------------------------------------

RULE = """polkit.addRule(function(action, subject) {
  if (action.id.indexOf("org.freedesktop.NetworkManager.") == 0 && subject.user == "lab")
    return polkit.Result.YES;
});
"""


def reset():
    """A default route to replace and a resolver, as on a real desktop. An internal
    container network has no default route."""
    run("ip", "route", "replace", "default", "via", GATEWAY)
    if "podman" in os.environ.get("LAB_TOOL", ""):
        RESOLV.write_text(f"nameserver {PREFIX}.1\n")


def recover():
    """After a failed case: ends what it left behind, so that the next one starts
    from a clean network and fails only for a reason of its own."""
    managed = run("pgrep", "-x", "NetworkManager", ok=False).returncode == 0
    if managed:
        run("nmcli", "-w", "10", "connection", "delete", "lab-vpn", ok=False)
    names = ("openconnect", "openvpn", "openvpn.real", "vpnc-script")
    # The product of a case that was cut off.
    run("pkill", "-KILL", "-x", "rs-termix", ok=False)
    for name in names:
        run("pkill", "-KILL", "-x", name, ok=False)
    wait_for("the clients to end", lambda: not any(arguments(name) for name in names), 5)
    for line in run("ip", "-o", "link", "show").stdout.splitlines():
        device = line.split(": ")[1].split("@")[0]
        if device.startswith(("vpn", "tun")):
            run("ip", "link", "delete", device, ok=False)
    # What vpnc-script would put back the next time it disconnects.
    for name in ("defaultroute", "resolv.conf-backup"):
        Path("/var/run/vpnc", name).unlink(missing_ok=True)
    run("ip", "-4", "route", "flush", "table", "main")
    run("ip", "route", "add", f"{PREFIX}.0/24", "dev", "eth0", "src", OWN)
    reset()
    if managed:
        run("nmcli", "-w", "15", "connection", "up", "lab-eth0")
    before()
    return "clean"


def recovery():
    """A failed case must not make the next one fail."""
    global SCRIPT_SECONDS
    SCRIPT_SECONDS = 1
    stuck = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)", "vpnc-script"])
    try:
        openconnect("password")
        raise AssertionError("a hanging vpnc-script went unnoticed")
    except Failure as error:
        check("vpnc-script" in str(error), f"unexpected failure: {error}")
    finally:
        stuck.kill()
        stuck.wait()
    check(not arguments("openconnect"), "openconnect outlived a hanging vpnc-script")
    recover()
    saved = before()
    # As if this program had been killed in the middle of a full tunnel.
    a, client = account(), Client()
    session = sign_in("vpn-server:4436", a["password"], user=a["user"])
    check(session, f"sign-in failed: {LOG.read_text()[-1500:]}")
    client.start(["openconnect", "--protocol=anyconnect", "--cookie-on-stdin", "--servercert",
                  session["FINGERPRINT"], "--resolve", session["RESOLVE"], "--interface", "vpn0",
                  session["CONNECT_URL"]], session["COOKIE"])
    through("10.71.6.", True, True, client.alive)
    recover()
    client.process.wait(5)
    check(before() == saved, f"not restored\n--- before\n{saved}\n--- after\n{snapshot()}")
    return "a hanging vpnc-script and an abandoned client leave nothing behind"


def no_offload():
    """NetworkManager's plugin has no option for --disable-dco, so wrap the program.
    A LAB-ONLY change; a real host keeps kernel offload. 2.6 would only make the
    HOST kernel look for a module (see openvpn above). With 2.7 NetworkManager also
    reports "activated" while no traffic passes. Older versions have no offload."""
    if openvpn_version() < (2, 6):
        return
    path = Path(run("sh", "-c", "readlink -f $(command -v openvpn)").stdout.strip())
    real = path.with_name(path.name + ".real")
    if real.exists():
        return
    path.rename(real)
    path.write_text(f'#!/bin/sh\n[ $# -gt 1 ] && exec {real} "$@" --disable-dco\nexec {real} "$@"\n')
    path.chmod(0o755)


def polkit():
    run("pkill", "-x", "polkitd", ok=False)
    wait_for("polkitd to stop", lambda: run("pgrep", "-x", "polkitd", ok=False).returncode)
    program = next(p for p in ("/usr/lib/polkit-1/polkitd", "/usr/libexec/polkitd") if os.path.exists(p))
    with open("/tmp/polkit.log", "ab") as log:
        # With its messages: what it answered belongs to the log of a failed case.
        subprocess.Popen([program], stdout=log, stderr=log, start_new_session=True)
    wait_for("polkitd", lambda: run("dbus-send", "--system", "--print-reply", "--dest=org.freedesktop.DBus",
                                    "/", "org.freedesktop.DBus.GetNameOwner",
                                    "string:org.freedesktop.PolicyKit1", ok=False).returncode == 0)


def permission():
    """May the ordinary user control the network? Only reads: with NetworkManager
    1.52 and 1.58 a refused call drops eth0 and its DNS servers."""
    text = run("nmcli", "-t", "-f", "PERMISSION,VALUE", "general", "permissions", user="lab").stdout
    return dict(line.rsplit(":", 1) for line in text.splitlines()).get(
        "org.freedesktop.NetworkManager.network-control")


def networkmanager():
    """Starts the system bus, polkit and NetworkManager. No systemd is needed."""
    if run("pgrep", "-x", "NetworkManager", ok=False).returncode == 0:
        return "already running"
    began = time.monotonic()
    no_offload()
    for folder in ("/run/dbus", "/run/polkit-1", "/run/NetworkManager", "/etc/polkit-1/rules.d"):
        os.makedirs(folder, exist_ok=True)
    run("dbus-uuidgen", "--ensure=/etc/machine-id")
    # Not captured: the daemon would keep the pipe open.
    subprocess.run(["dbus-daemon", "--system", "--fork"], check=True, stdout=subprocess.DEVNULL,
                   stderr=subprocess.DEVNULL, timeout=20)
    polkit()
    Path("/etc/NetworkManager/NetworkManager.conf").write_text(
        "[main]\nplugins=keyfile\nno-auto-default=*\ndns=default\nauth-polkit=true\n"
        "[connectivity]\nenabled=false\n"
        # CORE has what NetworkManager asks polkit, for the log of a failed case.
        "[logging]\ndomains=DEFAULT,CORE:DEBUG\n")
    # NetworkManager must own eth0 and the default route. While eth0 is merely
    # "connected (externally)" it refuses every VPN: "Could not find source connection".
    profile = Path("/etc/NetworkManager/system-connections/lab-eth0.nmconnection")
    resolver = f"dns={PREFIX}.1;\n" if "podman" in os.environ.get("LAB_TOOL", "") else ""
    profile.write_text(
        "[connection]\nid=lab-eth0\nuuid=11111111-2222-4333-8444-555555555555\ntype=ethernet\n"
        "interface-name=eth0\nautoconnect=true\n"
        f"[ipv4]\nmethod=manual\naddress1={OWN}/24,{GATEWAY}\n{resolver}[ipv6]\nmethod=disabled\n")
    profile.chmod(0o600)
    with open("/tmp/nm.log", "wb") as log:
        subprocess.Popen(["NetworkManager", "--debug"], stdout=log, stderr=log, start_new_session=True)
    wait_for("NetworkManager", lambda: run("nmcli", "general", "status", ok=False).returncode == 0)
    run("nmcli", "-w", "15", "connection", "up", "lab-eth0")
    state = run("nmcli", "-t", "-f", "DEVICE,STATE,CONNECTION", "device").stdout
    check("eth0:connected:lab-eth0" in state.splitlines(), f"eth0 is not managed: {state}")
    refused = permission()
    check(refused not in (None, "yes"), f"without a polkit rule the user may control the network: {refused}")
    rule = Path("/etc/polkit-1/rules.d/10-lab.rules")
    rule.write_text(RULE)
    rule.chmod(0o644)
    polkit()
    wait_for("the polkit rule", lambda: permission() == "yes", 10)
    before()
    return (f"NetworkManager {run('nmcli', '--version').stdout.split()[-1]} owns eth0, user permission "
            f"{refused} without and yes with a polkit rule, {time.monotonic() - began:.2f} s")


def through_networkmanager(network, kind, data, secrets=None, started=lambda: None):
    """One tunnel as the ordinary user, with a saved profile (nmcli has no volatile one)."""
    def pairs(values):
        check(not any("," in value for value in values.values()), "nmcli cannot take a comma")
        return ",".join(f"{key}={value}" for key, value in values.items())

    # never-default: otherwise NetworkManager makes OpenVPN the default route even
    # when the server pushes a split route only.
    run("nmcli", "connection", "add", "type", "vpn", "vpn-type", kind, "con-name", "lab-vpn",
        "ifname", "*", "autoconnect", "no", "ipv4.never-default", "yes", "vpn.data", pairs(data),
        *(("vpn.secrets", pairs(secrets)) if secrets else ()), user="lab")
    def start():
        run("nmcli", "-w", "20", "connection", "up", "lab-vpn", user="lab")
        started()

    try:
        return tunnel(network, False, True, start,
                      lambda: run("nmcli", "-w", "20", "connection", "down", "lab-vpn", user="lab", ok=False))
    finally:
        run("nmcli", "connection", "delete", "lab-vpn", user="lab")


def nm_openvpn():
    networkmanager()

    def started():
        running = arguments("openvpn")
        check(running and all("--disable-dco" in line for line in running),
              f"NetworkManager runs openvpn without --disable-dco: {running}")

    return through_networkmanager("10.72.4.", "openvpn", {
        "remote": "vpn-server:1194", "connection-type": "tls", "ca": f"{SHARE}/ca.crt",
        "cert": f"{SHARE}/client.crt", "key": f"{SHARE}/client.key", "dev": "tun",
        "remote-cert-tls": "server"}, started=started)


def nm_openconnect():
    networkmanager()
    _, network, session = openconnect_session("password")
    return through_networkmanager(
        network, "openconnect", {"gateway": "vpn-server:4431", "protocol": "anyconnect"},
        {"cookie": session["COOKIE"], "gwcert": session["FINGERPRINT"],
         "gateway": session["CONNECT_URL"], "resolve": session["RESOLVE"]})


ACTIONS = {"openconnect": openconnect, "openvpn": openvpn, "fake": fake, "browser": browser,
           "networkmanager": networkmanager, "nm-openvpn": nm_openvpn,
           "nm-openconnect": nm_openconnect, "reset": reset, "recover": recover, "recovery": recovery}


def main():
    try:
        print(ACTIONS[sys.argv[1]](*sys.argv[2:]) or "")
    except (Failure, subprocess.TimeoutExpired, OSError) as error:
        print(f"{error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
