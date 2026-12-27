#!/usr/bin/env python3
"""Run with a local binary, OpenConnect, its NetworkManager plugin's .name file,
openssl, dbus-python and PyGObject with libnm.

The portal and gateway listen on loopback. A private D-Bus daemon replaces the
system bus for the child runtime, with a fake NetworkManager that asks the
product's secret agent for the session. No host NetworkManager or tunnel is used.
The runtime is driven through its HTTP API, as the web page does.
Add --keyring to run a disposable Secret Service and test restart and rotation.
"""
import base64
import hashlib
import http.server
import json
import os
import pwd
import re
import signal
import ssl
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.request
from contextlib import contextmanager, nullcontext
from pathlib import Path
from urllib.parse import parse_qs

import dbus.service
import gi
from dbus.mainloop.glib import DBusGMainLoop

gi.require_version("NM", "1.0")
from gi.repository import GLib, NM as LibNM


class Portal(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        path = self.path.split("?")[0]
        # A POST without a body need not send a length.
        length = int(self.headers.get("Content-Length") or 0)
        body = parse_qs(self.rfile.read(length).decode())
        self.server.paths.append(path)
        if path.endswith("/prelogin.esp"):
            xml = ("<prelogin-response><status>Success</status>"
                   "<authentication-message>Test login</authentication-message>"
                   "<username-label>Username</username-label><password-label>Password</password-label>"
                   "</prelogin-response>")
        elif path == "/global-protect/getconfig.esp":
            if body.get("passwd") == ["wrong-fixture-password"]:
                # What GlobalProtect answers for a wrong password, as does
                # OpenConnect's own fake GlobalProtect server.
                self.send_error(512, "Invalid username or password")
                return
            assert body["user"] == ["fixture"] and body["passwd"] == ["fixture-password"]
            xml = ('<policy><portal-name>Test</portal-name><gateways><external><list>'
                   f'<entry name="localhost:{self.server.server_port}"><description>Only gateway</description>'
                   '<priority>1</priority></entry></list></external></gateways></policy>')
        elif path == "/ssl-vpn/login.esp":
            args = ["", "fixture-cookie", "0"*40, "fixture-portal", "fixture", "local",
                    "vsys1", "domain", "", "", "", "", "tunnel", "-1", "4100"]
            xml = "<jnlp><application-desc>" + "".join(f"<argument>{s}</argument>" for s in args) + "</application-desc></jnlp>"
        else:
            self.send_error(404)
            return
        data = ('<?xml version="1.0"?>' + xml).encode()
        self.send_response(200)
        self.send_header('Content-type', 'application/xml')
        self.send_header('Content-Length', str(len(data)))
        self.end_headers()
        self.wfile.write(data)


def portal(root):
    subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes",
                    "-subj", "/CN=vpn.fixture.invalid", "-days", "1", "-keyout", "key",
                    "-out", "cert"], cwd=root, check=True, stderr=subprocess.DEVNULL)
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(root / "cert", root / "key")
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Portal)
    server.socket = context.wrap_socket(server.socket, server_side=True)
    public = subprocess.check_output(["openssl", "pkey", "-in", str(root / "key"), "-pubout", "-outform", "DER"])
    server.pin = "pin-sha256:" + base64.b64encode(hashlib.sha256(public).digest()).decode()
    server.paths = []
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server

NM = "org.freedesktop.NetworkManager"
MANAGER = "/org/freedesktop/NetworkManager"
AGENT_MANAGER = MANAGER + "/AgentManager"
AGENT = MANAGER + "/SecretAgent"
ACTIVE = MANAGER + "/ActiveConnection/1"
ACTIVE_INTERFACE = NM + ".Connection.Active"
ADDRESS = "10.255.77.2"


def variant(field):
    """A dbus-python value as GLib's, so that libnm can read it."""
    if isinstance(field, (dbus.String, dbus.ObjectPath)):
        return GLib.Variant("s", str(field))
    for kind, signature in ((dbus.Boolean, "b"), (dbus.Int32, "i"), (dbus.UInt32, "u"),
                            (dbus.Int64, "x"), (dbus.UInt64, "t"), (dbus.Byte, "y")):
        if isinstance(field, kind):
            return GLib.Variant(signature, int(field))
    if isinstance(field, dbus.Array):
        items = [variant(item) for item in field]
        return GLib.Variant.new_array(GLib.VariantType(str(field.signature)), items)
    if isinstance(field, dbus.Dictionary):
        key, value = str(field.signature)[0], str(field.signature)[1:]
        entries = [GLib.Variant.new_dict_entry(
            GLib.Variant(key, str(name)),
            GLib.Variant.new_variant(variant(item)) if value == "v" else variant(item))
            for name, item in field.items()]
        return GLib.Variant.new_array(GLib.VariantType(f"{{{field.signature}}}"), entries)
    raise TypeError(type(field))


class Manager(dbus.service.Object):
    """NetworkManager, as far as one OpenConnect activation needs it."""
    SUPPORTS_MULTIPLE_OBJECT_PATHS = True
    starts = stops = 0
    fail_activation = False
    state = 4
    uuid = ""

    def __init__(self, name, path, bus):
        super().__init__(name, path)
        self.bus = bus
        self.failures = []

    @dbus.service.method(NM, in_signature="", out_signature="a{ss}")
    def GetPermissions(self):
        return {NM + ".network-control": "yes", NM + ".settings.modify.own": "yes"}

    @dbus.service.method(NM + ".AgentManager", in_signature="su", out_signature="")
    def RegisterWithCapabilities(self, identifier, capabilities):
        assert identifier.startswith("rs-termix.")

    @dbus.service.method("org.freedesktop.DBus.ObjectManager", in_signature="", out_signature="a{oa{sa{sv}}}")
    def GetManagedObjects(self):
        if self.state == 4:
            return dbus.Dictionary({}, signature="oa{sa{sv}}")
        config = MANAGER + "/IP4Config/1"
        address = dbus.Dictionary({"address": ADDRESS, "prefix": dbus.UInt32(32)}, signature="sv")
        return {
            ACTIVE: {ACTIVE_INTERFACE: {"Uuid": self.uuid, "State": dbus.UInt32(self.state),
                                        "Vpn": dbus.Boolean(True), "Ip4Config": dbus.ObjectPath(config)}},
            config: {NM + ".IP4Config": {"AddressData": dbus.Array([address], signature="a{sv}")}},
        }

    @dbus.service.method(NM, in_signature="a{sa{sv}}ooa{sv}", out_signature="ooa{sv}",
                         sender_keyword="sender")
    def AddAndActivateConnection2(self, settings, device, specific, options, sender=None):
        try:
            self.check_request(settings, device, specific, options)
        except BaseException as error:
            self.failures.append(repr(error))
            raise
        self.uuid = str(settings["connection"]["uuid"])
        self.state = 2
        GLib.idle_add(self.ask_for_secrets, settings, sender)
        return dbus.ObjectPath(MANAGER + "/Settings/1"), dbus.ObjectPath(ACTIVE), {}

    def check_request(self, settings, device, specific, options):
        # Let the installed NetworkManager library validate the request offline.
        # SimpleConnection never opens a system bus or changes host settings.
        sections = {str(section): {str(key): variant(value) for key, value in fields.items()}
                    for section, fields in settings.items()}
        profile = LibNM.SimpleConnection.new_from_dbus(GLib.Variant("a{sa{sv}}", sections))
        assert profile.verify()
        assert options == {"persist": "volatile", "bind-activation": "dbus-client"}
        assert device == specific == "/"
        account = pwd.getpwuid(os.getuid()).pw_name
        meta = settings["connection"]
        assert meta["permissions"] == [f"user:{account}:"]
        assert not meta["autoconnect"] and meta["id"] == "rs-termix-" + meta["uuid"]
        vpn = settings["vpn"]
        assert vpn["service-type"] == NM + ".openconnect"
        assert vpn["data"]["protocol"] == "gp"
        # The session is handed out through the secret agent only, and never stored.
        assert "secrets" not in vpn
        assert all(vpn["data"][f"{key}-flags"] == "2" for key in ("cookie", "gateway", "gwcert", "resolve"))
        assert "fixture-password" not in str(settings) and "fixture-cookie" not in str(settings)

    def ask_for_secrets(self, settings, sender):
        def answered(reply):
            try:
                secrets = reply["vpn"]["secrets"]
                assert "authcookie=fixture-cookie" in secrets["cookie"]
                assert secrets["gwcert"] == self.pin
                assert secrets["gateway"] == f"https://localhost:{self.port}/"
                assert secrets["resolve"] == "localhost:127.0.0.1"
            except BaseException as error:
                self.failures.append(repr(error))
                self.end(0)
                return
            if self.fail_activation:
                self.end(0)
                return
            self.starts += 1
            self.state = 2
            self.VpnStateChanged(5, 1)

        def refused(error):
            self.failures.append(f"no secrets: {error}")
            self.end(0)

        agent = self.bus.get_object(sender, AGENT, introspect=False)
        agent.GetSecrets(settings, dbus.ObjectPath(MANAGER + "/Settings/1"), "vpn",
                         dbus.Array([], signature="s"), dbus.UInt32(0),
                         dbus_interface=NM + ".SecretAgent", signature="a{sa{sv}}osasu",
                         reply_handler=answered, error_handler=refused)
        return False

    def end(self, reason):
        self.state = 4
        self.VpnStateChanged(7, reason)

    # Sent from every path of this object; the product listens to the active one.
    @dbus.service.signal(NM + ".VPN.Connection", signature="uu")
    def VpnStateChanged(self, state, reason):
        pass

    @dbus.service.method("org.freedesktop.DBus.Properties", in_signature="ss", out_signature="v")
    def Get(self, interface, prop):
        assert interface == ACTIVE_INTERFACE and prop == "State"
        return dbus.UInt32(self.state)

    @dbus.service.method(NM, in_signature="o", out_signature="")
    def DeactivateConnection(self, path):
        assert path == ACTIVE
        self.stops += 1
        GLib.idle_add(lambda: self.end(2) and False)


@contextmanager
def keyring(root):
    home = root / "keyring-home"
    home.mkdir(mode=0o700)
    runtime = home / "run"
    runtime.mkdir(mode=0o700)
    env = {
        "HOME": str(home), "PATH": "/usr/bin:/bin", "XDG_RUNTIME_DIR": str(runtime),
        "XDG_DATA_HOME": str(home / "data"), "XDG_CONFIG_HOME": str(home / "config"),
    }
    with subprocess.Popen(["dbus-daemon", "--session", "--nofork", "--print-address=1"],
                          stdout=subprocess.PIPE, text=True, env=env) as session:
        try:
            address = session.stdout.readline().strip()
            assert address.startswith("unix:") and address != os.environ.get("DBUS_SESSION_BUS_ADDRESS")
            env["DBUS_SESSION_BUS_ADDRESS"] = address
            command = ["gnome-keyring-daemon", "--foreground", "--components=secrets",
                       "--unlock", "--control-directory", str(runtime / "control")]
            with subprocess.Popen(command, env=env, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL,
                                  stderr=subprocess.DEVNULL) as service:
                try:
                    service.stdin.write(b"throwaway-keyring-master")
                    service.stdin.close()
                    for _ in range(100):
                        if (home / "data/keyrings/login.keyring").exists():
                            break
                        assert service.poll() is None
                        time.sleep(.04)
                    assert (home / "data/keyrings/login.keyring").exists()
                    yield env
                finally:
                    service.terminate()
        finally:
            session.terminate()


def entries(address):
    bus = dbus.bus.BusConnection(address)
    service = bus.get_object("org.freedesktop.secrets", "/org/freedesktop/secrets")
    unlocked, locked = service.SearchItems({"application": "rs-termix"},
                                          dbus_interface="org.freedesktop.Secret.Service")
    return len(unlocked) + len(locked)


def exercise(proc, manager, server, phase, session, findings):
    match = None
    while line := proc.stdout.readline():
        match = re.search(rb"(http://127\.0\.0\.1:\d+)/?#token=([A-Za-z0-9-]+)", line)
        if match:
            break
    assert match
    base, token = [s.decode() for s in match.groups()]
    client = urllib.request.build_opener(urllib.request.ProxyHandler({}))

    def http(path, body=None, status=200):
        request = urllib.request.Request(
            base + path, None if body is None else json.dumps(body).encode(),
            headers={"Authorization": "Bearer " + token, "Origin": base, "Content-Type": "application/json"})
        try:
            with client.open(request, timeout=15) as response:
                code, result = response.status, response.read()
        except urllib.error.HTTPError as error:
            code, result = error.code, error.read()
        assert b"fixture-password" not in result and b"fixture-cookie" not in result
        assert code == status, f"{path} answered {code}: {result[:600]}"
        return json.loads(result)

    def call(action, status=200, **data):
        return http("/api/network", dict(action=action, **data), status).get("rows", [])

    def answer(prompt, value, status=200):
        http("/api/ssh", {"action": "answer", "id": prompt["id"], "answer": value}, status)

    def poll():
        reply = http("/api/status")
        return reply.get("vpn") or {"stage": "off"}, reply.get("prompts", [])

    def wait(what, condition, seconds=20):
        end = time.monotonic() + seconds
        while True:
            vpn, prompts = poll()
            if condition(vpn, prompts):
                return vpn, prompts
            assert not manager.failures, manager.failures
            assert time.monotonic() < end, f"expected {what}, found {vpn} {prompts}"
            time.sleep(.05)

    def stage(name):
        return wait(name, lambda vpn, prompts: vpn["stage"] == name and not prompts)[0]

    def question(kind, target=None):
        _, prompts = wait(f"a {kind} question", lambda vpn, prompts: any(
            p["kind"] == kind and (not target or p.get("server") == target) for p in prompts))
        return next(p for p in prompts if p["kind"] == kind)

    def trust_both(kind="trust-once", changed=False):
        """The portal's certificate, then the one of the gateway it sends us to."""
        for host in ("127.0.0.1", "localhost"):
            prompt = question("certificate", host)
            assert prompt["changed"] == changed and prompt["port"] == server.server_port, prompt
            assert prompt["fingerprint"] == server.current, prompt
            answer(prompt, {"type": kind})

    def connect(password=None, remember=False, status=200):
        call("connect", status, **ref(), remember=remember,
             **({"password": password} if password is not None else {}))

    def row():
        return call("list")[0]

    def ref():
        profile = row()["profile"]
        return dict(id=profile["id"], revision=profile["revision"])

    def off():
        call("disconnect", id=ref()["id"])
        stage("off")

    def failed(code):
        vpn = wait(f"a failure with {code}", lambda vpn, prompts: vpn["stage"] in ("failed", "needs-sign-in"))[0]
        assert vpn["error"]["code"] == code, vpn
        return vpn

    gateway = f"127.0.0.1:{server.server_port}"
    spec = dict(kind="openconnect", name="", gateway=gateway, username="fixture", protocol="gp")
    server.current = server.pin

    if phase == "locked":
        saved = row()
        assert saved["savedPassword"] and saved["savedPins"] == 2, saved
        call("connect", 400, id=saved["profile"]["id"], revision="stale")
        before = len(server.paths)
        connect()
        # The saved pins cannot be read, so the server is not contacted.
        vpn = failed("certificate-unknown")
        assert "keyring" in vpn["notice"], vpn
        assert len(server.paths) == before
        call("forgetVpnLogin", 400, id=saved["profile"]["id"])
        assert row()["savedPassword"] and entries(session) >= 1
        return

    if phase == "reopen":
        before = len(server.paths)
        connect()
        vpn = stage("connected")
        assert vpn["address"] == ADDRESS and len(server.paths) == before + 3, vpn
        # Not while it is in use.
        call("forgetVpnLogin", 400, id=ref()["id"])
        call("save", 400, **ref(), spec=dict(spec, name="other", gateway="new.invalid"))
        off()
        # Replace the TLS identity on the same port. No credentials may be
        # posted until a new trust decision is made, even after a restart.
        with tempfile.TemporaryDirectory() as rotated:
            other = portal(Path(rotated))
            try:
                server.socket.context.load_cert_chain(Path(rotated) / "cert", Path(rotated) / "key")
                server.current = manager.pin = other.pin
                before = len(server.paths)
                connect()
                prompt = question("certificate", "127.0.0.1")
                assert prompt["changed"] and prompt["fingerprint"] == other.pin, prompt
                assert len(server.paths) == before
                off()
                # One-time approval of a changed peer must not overwrite saved trust.
                for kind in ("trust-once", "trust"):
                    connect()
                    trust_both(kind, changed=True)
                    stage("connected")
                    off()
                connect()
                stage("connected")
                off()
            finally:
                other.shutdown()
                other.server_close()
        call("forgetVpnLogin", id=ref()["id"])
        saved = row()
        assert not saved["savedPassword"] and saved["savedPins"] == 0 and not entries(session), saved
        # Without a saved sign-in it asks again, and sends no credentials meanwhile.
        before = len(server.paths)
        connect()
        answer(question("certificate", "127.0.0.1"), {"type": "trust-once"})
        question("password")
        assert server.paths[before:] in ([], ["/global-protect/prelogin.esp"]), server.paths[before:]
        off()
        # Remember just the password and manually remove the item from the
        # disposable Secret Service. Forget must also work with a missing item.
        connect("fixture-password", remember=True)
        trust_both()
        stage("connected")
        saved = row()
        assert saved["savedPassword"] and saved["savedPins"] == 0 and entries(session) == 1, saved
        off()
        subprocess.run(["/usr/bin/secret-tool", "clear", "application", "rs-termix"],
                       env={"DBUS_SESSION_BUS_ADDRESS": session}, check=True, timeout=4)
        assert not entries(session)
        call("forgetVpnLogin", id=ref()["id"])
        assert not row()["savedPassword"]
        # Certificate-only trust survives reconnects with manually entered passwords.
        connect("fixture-password")
        trust_both("trust")
        stage("connected")
        saved = row()
        assert not saved["savedPassword"] and saved["savedPins"] == 2, saved
        off()
        connect()
        answer(question("password"), {"type": "secret", "value": "fixture-password"})
        stage("connected")
        off()
        assert not call("remove", **ref()) and not entries(session)
        return

    # The phases "once" and "save".
    call("saveVpn", 400, spec=spec, password="a\nyes", remember=False, connect=True)
    assert not call("list")
    saved = call("saveVpn", spec=spec, remember=False, connect=False)[0]
    assert saved["profile"]["spec"]["name"] == "127.0.0.1", saved["profile"]
    # A question that is cancelled: nothing was sent.
    connect("fixture-password")
    old = question("certificate", "127.0.0.1")
    assert old["fingerprint"] == server.pin and not old["changed"]
    assert not server.paths and not manager.starts
    off()
    assert not poll()[1]
    connect("fixture-password")
    assert question("certificate", "127.0.0.1")["id"] != old["id"]
    answer(old, {"type": "trust-once"}, 409)
    assert not server.paths
    trust_both()
    vpn = stage("connected")
    assert vpn["address"] == ADDRESS, vpn
    assert server.paths == ["/global-protect/prelogin.esp", "/global-protect/getconfig.esp", "/ssl-vpn/login.esp"]
    off()
    assert manager.starts == manager.stops == 1, (manager.starts, manager.stops)

    def refused(password, remember):
        """Every time the client asks again, the same wrong answer."""
        connect(password, remember=remember)
        answered = set()

        def ended(vpn, prompts):
            for prompt in prompts:
                if prompt["id"] not in answered:
                    answered.add(prompt["id"])
                    if prompt["kind"] == "certificate":
                        answer(prompt, {"type": "trust-once"})
                    elif prompt["kind"] == "password":
                        answer(prompt, {"type": "secret", "value": password, "remember": remember})
                    else:
                        assert prompt["kind"] == "interactive" and len(prompt["fields"]) == 1, prompt
                        answer(prompt, {"type": "fields", "values": [password]})
            return vpn["stage"] in ("failed", "needs-sign-in") and not prompts

        vpn = wait("a refusal", ended)[0]
        # Reported at the end, so that the rest is still tested.
        if vpn["error"]["code"] != "rejected":
            findings.append(f"a wrong password gives {vpn['error']}, not `rejected`")

    refused("wrong-fixture-password", phase == "save")
    saved = row()
    assert not saved["savedPassword"] and not saved["savedPins"], saved
    assert manager.starts == manager.stops == 1
    if phase == "save":
        assert not entries(session)
        manager.fail_activation = True
        connect("fixture-password", remember=True)
        trust_both()
        failed("activation")
        saved = row()
        assert not saved["savedPassword"] and not saved["savedPins"] and not entries(session), saved
        manager.fail_activation = False
        connect("fixture-password", remember=True)
        trust_both("trust")
        stage("connected")
        saved = row()
        assert saved["savedPassword"] and saved["savedPins"] == 2, saved
        assert entries(session) >= 1
        off()


def run(binary, root, session, findings):
    DBusGMainLoop(set_as_default=True)
    server = portal(root)
    with subprocess.Popen(["dbus-daemon", "--session", "--nofork", "--print-address=1"],
                          stdout=subprocess.PIPE, text=True) as daemon:
        try:
            address = daemon.stdout.readline().strip()
            assert address.startswith("unix:")
            bus = dbus.bus.BusConnection(address)
            name = dbus.service.BusName(NM, bus)
            manager = Manager(name, MANAGER, bus)
            manager.port = server.server_port
            manager.pin = server.pin
            for path in (ACTIVE, AGENT_MANAGER, "/org/freedesktop"):
                manager.add_to_connection(bus, path)
            loop = GLib.MainLoop()
            threading.Thread(target=loop.run, daemon=True).start()
            env = {"HOME": str(root), "PATH": "/usr/bin:/bin", "DBUS_SYSTEM_BUS_ADDRESS": address}
            for phase in (("save", "locked", "reopen") if session else ("once",)):
                env["DBUS_SESSION_BUS_ADDRESS"] = (session if phase in ("save", "reopen")
                                                   else "unix:path=" + str(root / "missing"))
                with subprocess.Popen([binary, "--db", str(root / "vpn.db"), "serve", "--enable-vpn", "--port", "0"],
                                      stdout=subprocess.PIPE, stderr=subprocess.STDOUT, env=env) as proc:
                    try:
                        exercise(proc, manager, server, phase, session, findings)
                    finally:
                        proc.send_signal(signal.SIGINT)
                        try:
                            output = proc.communicate(timeout=20)[0]
                        except subprocess.TimeoutExpired:
                            proc.kill()
                            output = proc.communicate()[0]
                        if sys.exc_info()[0]:
                            print(output.decode(errors="replace")[-3000:], file=sys.stderr)
                        assert b"fixture-password" not in output and b"fixture-cookie" not in output
                assert not manager.failures, manager.failures
            # The pins are encrypted in the keyring, and nothing else may hold them.
            for db in root.glob("vpn.db*"):
                assert not any(secret in db.read_bytes() for secret in
                               (b"fixture-password", b"fixture-cookie", server.pin.encode(), manager.pin.encode()))
            loop.quit()
        finally:
            daemon.terminate()
            server.shutdown()
            server.server_close()


if __name__ == "__main__":
    findings = []
    with tempfile.TemporaryDirectory() as tmp:
        with (keyring(Path(tmp)) if "--keyring" in sys.argv else nullcontext({})) as env:
            run(sys.argv[1], Path(tmp), env.get("DBUS_SESSION_BUS_ADDRESS"), findings)
            if env and not findings:
                print("Passed device keyring retention, unavailable keyring, restart, rotated certificate and forget.")
    if findings:
        sys.exit("Everything else passed, but " + "; ".join(findings))
    print("Passed GlobalProtect login, certificate cancellation, redirect, temporary tunnel request and stop on a private bus.")
