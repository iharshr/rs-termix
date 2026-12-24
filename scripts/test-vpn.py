#!/usr/bin/env python3
"""Run with a local binary, OpenConnect, openssl, dbus-python and PyGObject with libnm.

The portal and gateway listen on loopback. A private D-Bus daemon replaces the
system bus for the child runtime. No host NetworkManager or tunnel is used.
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
        body = parse_qs(self.rfile.read(int(self.headers["Content-Length"])).decode())
        self.server.paths.append(path)
        if path.endswith("/prelogin.esp"):
            xml = ("<prelogin-response><status>Success</status>"
                   "<authentication-message>Test login</authentication-message>"
                   "<username-label>Username</username-label><password-label>Password</password-label>"
                   "</prelogin-response>")
        elif path == "/global-protect/getconfig.esp":
            if body.get("passwd") == ["wrong-fixture-password"]:
                self.send_error(403)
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
ACTIVE = MANAGER + "/ActiveConnection/1"


class Manager(dbus.service.Object):
    SUPPORTS_MULTIPLE_OBJECT_PATHS = True
    starts = stops = checks = 0

    @dbus.service.method(NM, in_signature="a{sa{sv}}ooa{sv}", out_signature="ooa{sv}")
    def AddAndActivateConnection2(self, settings, device, specific, options):
        # Let the installed NetworkManager library validate the request offline.
        # SimpleConnection never opens a system bus or changes host settings.
        def variant(field):
            if isinstance(field, dbus.String):
                return GLib.Variant("s", field)
            if isinstance(field, dbus.Boolean):
                return GLib.Variant("b", bool(field))
            if isinstance(field, dbus.Array):
                return GLib.Variant("a" + field.signature, field)
            if isinstance(field, dbus.Dictionary):
                return GLib.Variant("a{" + field.signature + "}", field)
            raise TypeError(type(field))

        sections = {section: {key: variant(value) for key, value in fields.items()}
                    for section, fields in settings.items()}
        profile = LibNM.SimpleConnection.new_from_dbus(GLib.Variant("a{sa{sv}}", sections))
        assert profile.verify() and profile.verify_secrets()
        assert options == {"persist": "volatile", "bind-activation": "dbus-client"}
        assert device == specific == "/"
        account = pwd.getpwuid(os.getuid()).pw_name
        meta = settings["connection"]
        assert meta["permissions"] == [f"user:{account}:"]
        assert not meta["autoconnect"] and meta["id"] == "rs-termix-" + meta["uuid"]
        vpn = settings["vpn"]
        assert vpn["service-type"] == NM + ".openconnect"
        assert vpn["data"]["protocol"] == "gp"
        secrets = vpn["secrets"]
        assert "fixture-password" not in str(settings)
        assert "authcookie=fixture-cookie" in secrets["cookie"]
        assert secrets["gwcert"] == self.pin
        assert secrets["gateway"] == f"https://localhost:{self.port}/"
        assert secrets["resolve"] == "localhost:127.0.0.1"
        self.starts += 1
        return MANAGER + "/Settings/1", ACTIVE, {}

    @dbus.service.method("org.freedesktop.DBus.Properties", in_signature="ss", out_signature="v")
    def Get(self, interface, prop):
        assert interface == NM + ".Connection.Active" and prop == "State"
        self.checks += 1
        return dbus.UInt32(1 if self.checks == 1 else 2)

    @dbus.service.method(NM, in_signature="o", out_signature="")
    def DeactivateConnection(self, path):
        assert path == ACTIVE
        self.stops += 1


def exercise(proc, manager, server):
    match = None
    while line := proc.stdout.readline():
        match = re.search(rb"(http://127\.0\.0\.1:\d+)/?#token=([A-Za-z0-9-]+)", line)
        if match:
            break
    assert match
    base, token = [s.decode() for s in match.groups()]
    client = urllib.request.build_opener(urllib.request.ProxyHandler({}))

    def call(action, reject=False, **data):
        request = urllib.request.Request(base + "/api/network", json.dumps(dict(action=action, **data)).encode(),
            headers={"Authorization": "Bearer " + token, "Origin": base, "Content-Type": "application/json"})
        try:
            with client.open(request, timeout=5) as response:
                result = response.read()
                assert not reject
        except urllib.error.HTTPError as error:
            assert reject and error.code == 400
            result = error.read()
        assert b"fixture-password" not in result and b"fixture-cookie" not in result
        return json.loads(result).get("rows", [])

    def wait(state, target=None):
        for _ in range(120):
            row = call("list")[0]
            assert state == "failed" or row["state"] != "failed", row["detail"]
            if row["state"] == state and (not target or row["certificate"]["server"] == target):
                return row
            time.sleep(.05)
        raise AssertionError(f"Expected {state}, found {row['state']}")

    gateway = f"127.0.0.1:{server.server_port}"
    spec = dict(kind="openconnect", name="", gateway=gateway, username="fixture", protocol="gp")
    call("connectVpn", spec=spec, password="a\nyes", reject=True)
    assert not call("list")
    call("connectVpn", spec=spec, password="fixture-password")
    row = wait("verify", "127.0.0.1")
    profile = row["profile"]
    assert profile["spec"]["name"] == gateway
    ref = dict(id=profile["id"], revision=profile["revision"])
    old = row["certificate"]["token"]
    assert row["certificate"]["fingerprint"] == server.pin
    call("connectVpn", spec=spec, password="fixture-password", reject=True)
    assert not server.paths and not manager.starts
    call("stop", **ref)
    wait("stopped")
    call("connectVpn", spec=spec, password="fixture-password", **ref)
    cert = wait("verify", "127.0.0.1")["certificate"]
    call("trust", challenge=old, reject=True, **ref)
    assert not server.paths
    call("trust", challenge=cert["token"], **ref)
    second = wait("verify", "localhost")["certificate"]
    assert second["token"] != cert["token"]
    assert second["fingerprint"] == cert["fingerprint"]
    assert second["fingerprint"] == server.pin
    call("trust", challenge=cert["token"], reject=True, **ref)
    call("trust", challenge=second["token"], **ref)
    wait("running")
    assert server.paths == ["/global-protect/prelogin.esp", "/global-protect/getconfig.esp", "/ssl-vpn/login.esp"]
    call("stop", **ref)
    wait("stopped")
    assert manager.starts == manager.stops == 1 and manager.checks >= 2
    call("connectVpn", spec=spec, password="wrong-fixture-password", **ref)
    cert = wait("verify", "127.0.0.1")["certificate"]
    call("trust", challenge=cert["token"], **ref)
    assert "login failed" in wait("failed")["detail"]
    assert manager.starts == manager.stops == 1


def run(binary, root):
    DBusGMainLoop(set_as_default=True)
    server = portal(root)
    with subprocess.Popen(["dbus-daemon", "--session", "--nofork", "--print-address=1"],
                          stdout=subprocess.PIPE, text=True) as daemon:
        try:
            address = daemon.stdout.readline().strip()
            assert address.startswith("unix:")
            bus = dbus.bus.BusConnection(address)
            name = dbus.service.BusName(NM, bus)
            manager = Manager(name, MANAGER)
            manager.port = server.server_port
            manager.pin = server.pin
            manager.add_to_connection(bus, ACTIVE)
            loop = GLib.MainLoop()
            threading.Thread(target=loop.run, daemon=True).start()
            env = {"HOME": str(root), "PATH": "/usr/bin:/bin", "DBUS_SYSTEM_BUS_ADDRESS": address}
            with subprocess.Popen([binary, "--db", str(root / "vpn.db"), "serve", "--enable-vpn", "--port", "0"],
                                  stdout=subprocess.PIPE, stderr=subprocess.STDOUT, env=env) as proc:
                try:
                    exercise(proc, manager, server)
                finally:
                    proc.send_signal(signal.SIGINT)
                    output = proc.communicate(timeout=8)[0]
                    assert b"fixture-password" not in output and b"fixture-cookie" not in output
            for db in root.glob("vpn.db*"):
                assert not any(secret in db.read_bytes() for secret in (b"fixture-password", b"fixture-cookie"))
            loop.quit()
        finally:
            daemon.terminate()
            server.shutdown()
            server.server_close()


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        run(sys.argv[1], Path(tmp))
    print("Passed GlobalProtect login, certificate cancellation, redirect, temporary tunnel request and stop on a private bus.")
