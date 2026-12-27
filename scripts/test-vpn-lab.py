#!/usr/bin/env python3
"""VPN test against real ocserv and OpenVPN servers in containers.

Run: python3 -B scripts/test-vpn-lab.py target/debug/rs-termix [--client bookworm]

Builds scripts/vpn-lab with podman (or docker) and starts, on a network of its
own without a way out, a server with one ocserv or OpenVPN instance per sign-in
mode, OpenConnect's own fake gateways, and one client container with a real
NetworkManager. Certificates, accounts and passwords are generated inside the
containers for this run and kept in memory (tmpfs), not in the containers' files
on this machine's disk. Nothing uses or changes the host's NetworkManager, routes,
DNS or keyring.

The "lab-" cases check the lab itself with plain clients: every server answers,
carries HTTP through a tunnel, and leaves routes and DNS as they were. The other
cases are for the product: BINARY, built for the client system, is copied into the
client container, runs there as an ordinary user with "serve --enable-vpn" and is
driven through its HTTP API (vpn-lab/client/product.py).

For a failed product case the logs of NetworkManager, polkit and the product are
copied out of the client, without the lab's passwords and keys, to a new folder in
the temporary directory. The failure names it.

Containers and the network are removed afterwards, also after a failure or
Ctrl+C; one that cannot be removed fails the run. Ctrl+C during an image build
waits for that image. Images are kept for the next run, tagged with a hash of
their files. To remove them:
podman rmi $(podman images -q --filter reference='localhost/rs-termix-vpn-lab-*')

Needs /dev/net/tun. Rootless podman is the tested tool. Docker has no `--dns none`
and was never tried. Set RS_TERMIX_CONTAINER to "podman" or "docker" to choose.
Exit status: 0 on success, 1 on a failure, 77 when neither tool is installed, so
that a run which tested nothing is not mistaken for a pass. Standard library only.
"""
import argparse
import contextlib
import hashlib
import json
import os
from pathlib import Path
import secrets
import shutil
import signal
import subprocess
import sys
import tempfile
import textwrap
import time

FIXTURE = Path(__file__).resolve().with_name("vpn-lab")
LABEL = "rs-termix-vpn-lab"
# Containers end by themselves after this, in case this script is killed with -9.
LIFETIME = 3600
CLIENTS = {
    "bookworm": ("Containerfile.debian", "RELEASE=bookworm"),
    "trixie": ("Containerfile.debian", "RELEASE=trixie"),
    "fedora": ("Containerfile.fedora", None),
}

# Self-checks: name -> action of vpn-lab/client/lab.py. Plain clients come before
# NetworkManager, which would otherwise watch their devices.
LAB = {f"lab-openconnect-{mode}": ("openconnect", mode) for mode in (
    "password", "non-ascii-password", "one-time-code", "group", "certificate",
    "certificate-password", "full-tunnel", "banner")}
LAB |= {f"lab-openvpn-{mode}": ("openvpn", mode) for mode in (
    "certificate", "encrypted-key", "password", "tls-crypt", "tls-crypt-v2",
    "static-challenge", "dynamic-challenge", "tcp", "full-tunnel")}
LAB["lab-recovery"] = ("recovery",)
LAB |= {f"lab-sign-in-{name}": ("fake", protocol) for name, protocol in (
    ("globalprotect", "gp"), ("fortinet", "fortinet"), ("f5", "f5"), ("nc", "nc"))}
LAB |= {
    "lab-browser-sign-in": ("browser",),
    "lab-networkmanager": ("networkmanager",),
    "lab-networkmanager-openvpn": ("nm-openvpn",),
    "lab-networkmanager-openconnect": ("nm-openconnect",),
}
# Checks of this script; last, when every other case has left its traces.
DRIVER = {"lab-server-logs": "check_logs", "lab-secrets-in-memory": "check_secrets"}
LAB |= {name: ("driver",) for name in DRIVER}

# Product cases (section 13.2 of the stage 3 contract) and what each must show.
PRODUCT = {
    "ocserv-password": "a real tunnel after the password",
    "ocserv-wrong-password": "`rejected` in under 10 s",
    "ocserv-one-time-code": "the code is asked for, then a tunnel",
    "ocserv-group": "the group is offered, then a tunnel",
    "ocserv-unknown-group": "a saved group the server does not know is asked again",
    "ocserv-certificate": "a tunnel with a certificate only",
    "ocserv-certificate-password": "a tunnel with certificate and password",
    "ocserv-full-tunnel": "all traffic uses the tunnel",
    "ocserv-banner": "two banners do not disturb the sign-in, then a tunnel",
    "ocserv-non-ascii-password": "a tunnel with a non-ASCII password",
    "openvpn-certificate": "a tunnel with a certificate only",
    "openvpn-encrypted-key": "the passphrase is asked for, then a tunnel",
    "openvpn-password": "a real tunnel after the password",
    "openvpn-wrong-password": "`rejected`, and the password is not sent twice",
    "openvpn-tls-crypt": "a tunnel through tls-crypt",
    "openvpn-tls-crypt-v2": "a tunnel through tls-crypt-v2",
    "openvpn-static-challenge": "the code is asked for with the password",
    "openvpn-dynamic-challenge": "the code is asked for; bookworm: `challenge-unsupported`",
    "openvpn-udp": "a tunnel over UDP",
    "openvpn-tcp": "a tunnel over TCP",
    "openvpn-full-tunnel": "all traffic uses the tunnel",
    "openvpn-split-routing-all": "split server, routing `all`: the default route is the tunnel",
    "openvpn-split-routing-vpn-only": "split server, routing `vpn-only`: the default route stays",
}
for backend in ("ocserv", "openvpn"):
    PRODUCT |= {
        f"{backend}-http": "HTTP through the tunnel by address and by name",
        f"{backend}-status": "address, server and byte counters are shown",
        f"{backend}-restore": "routes and resolv.conf are identical after disconnect",
        f"{backend}-app-killed": "kill -9 of the product restores the network",
        f"{backend}-server-paused": "server paused 35 s: Reconnecting is shown, the tunnel survives",
        f"{backend}-client-killed": "the client process is killed: the product reconnects"
                                    + (" without a new sign-in" if backend == "ocserv" else ""),
        f"{backend}-server-restarted": "the product reconnects after a server restart",
        f"{backend}-session-kicked": "the product handles a session the server ended",
    }
# OpenVPN's client recovers by itself, so more can be asked only of a long outage.
PRODUCT["openvpn-server-restarted"] = "server down 35 s: Reconnecting is shown, then a tunnel again"
PRODUCT["openvpn-session-kicked"] = ("after the server ended the session the tunnel carries traffic again "
                                     "(the client may recover unnoticed)")
PRODUCT |= {
    "switch-ocserv-to-openvpn": "the first tunnel is gone before the second is up",
    "switch-openvpn-to-ocserv": "the first tunnel is gone before the second is up",
    "permission-denied": "an ordinary user without a polkit rule gets `permission`, without a call",
    "browser-sign-in": "`sso-unsupported` in under 5 s and no browser is started",
    "sign-in-globalprotect": "sign-in only, against the upstream fake",
    "sign-in-fortinet": "sign-in only, against the upstream fake",
    "sign-in-f5": "sign-in only, against the upstream fake",
    "sign-in-nc": "sign-in only, against the upstream fake",
    "no-secrets-left": "none in logs, arguments, database, /run/NetworkManager or files",
}
# Seconds a product case may take in all. Every step inside has a shorter limit.
PRODUCT_SECONDS = 300
# What the upstream fake must have been asked for, per sign-in only case.
FAKE_SIGN_INS = {
    "sign-in-globalprotect": ("gp", "/ssl-vpn/login.esp"),
    "sign-in-fortinet": ("fortinet", "/remote/logincheck"),
    "sign-in-f5": ("f5", "/my.policy"),
    "sign-in-nc": ("nc", "login.cgi"),
}


class Failure(Exception):
    pass


def container_tool():
    wanted = os.environ.get("RS_TERMIX_CONTAINER")
    for tool in [wanted] if wanted else ["podman", "docker"]:
        if shutil.which(tool):
            return tool
    return None


def host_modules():
    with contextlib.suppress(OSError):
        return {line.split()[0] for line in Path("/proc/modules").read_text().splitlines()}
    return set()


class Lab:
    def __init__(self, tool, client, keep):
        self.tool, self.client_name, self.keep = tool, client, keep
        self.podman = Path(tool).name.startswith("podman")
        self.id = secrets.token_hex(6)
        self.network = f"{LABEL}-{self.id}"
        self.server, self.fakes, self.client = (
            f"{self.network}-{role}" for role in ("server", "fakes", "client"))
        self.prefix = ""
        self.logs = None

    # --- running the tool --------------------------------------------------

    def run(self, *args, data=None, seconds=120, ok=True, finish=False):
        """The tool gets a session of its own: Ctrl+C reaches this script only,
        which then ends the tool in an orderly way, or with `finish` lets it end."""
        process = subprocess.Popen([self.tool, *map(str, args)],
                                   stdin=subprocess.DEVNULL if data is None else subprocess.PIPE,
                                   stdout=subprocess.PIPE, stderr=subprocess.PIPE, start_new_session=True)
        interrupted = False
        try:
            try:
                out, err = process.communicate(data, timeout=seconds)
            except KeyboardInterrupt:
                if not finish:
                    raise
                interrupted = True
                print("interrupted: finishing this image first (again to stop now)", file=sys.stderr)
                out, err = process.communicate(timeout=seconds)
        except BaseException as error:
            process.terminate()
            try:
                process.communicate(timeout=15)
            except subprocess.TimeoutExpired:
                process.kill()
                process.communicate()
            if isinstance(error, subprocess.TimeoutExpired):
                raise Failure(f"{self.tool} {args[0]} took over {seconds} s") from None
            if interrupted:
                print(f"stopped {self.tool} {args[0]}; it may leave a *-working-container, see "
                      f"{self.tool} ps -a --external", file=sys.stderr)
            raise
        if interrupted:
            raise KeyboardInterrupt
        if ok and process.returncode:
            raise Failure(f"{self.tool} {args[0]} failed ({process.returncode}): "
                          f"{err.decode(errors='replace').strip()[-2000:]}")
        return process.returncode, out, err.decode(errors="replace").strip()

    # --- images ------------------------------------------------------------

    def image(self, folder, file="Containerfile", argument=None, name=None):
        """Builds the image unless one with exactly these files exists."""
        digest = hashlib.sha256()
        for path in [FIXTURE / folder / file] + sorted(
                p for p in (FIXTURE / folder).iterdir() if p.suffix in (".py", ".sh")):
            digest.update(path.name.encode() + b"\0" + path.read_bytes() + b"\0")
        tag = f"localhost/{LABEL}-{name or folder}:{digest.hexdigest()[:12]}"
        if self.run("image", "inspect", tag, ok=False)[0]:
            began = time.monotonic()
            print(f"building {tag}", flush=True)
            # podman leaves its working containers behind when a build is stopped, and
            # nothing marks them as ours, so an interrupted build runs to its end.
            self.run("build", "-t", tag, "-f", FIXTURE / folder / file,
                     *(("--build-arg", argument) if argument else ()), FIXTURE / folder, seconds=1200, finish=True)
            print(f"built in {time.monotonic() - began:.1f} s", flush=True)
        return tag

    # --- containers --------------------------------------------------------

    def start_network(self):
        # 198.18.0.0/15 is reserved for test setups, so it is unlikely to be taken.
        for _ in range(8):
            prefix = f"198.18.{secrets.randbelow(256)}"
            code, _, error = self.run("network", "create", "--internal", "--label", f"{LABEL}={self.id}",
                                      "--subnet", f"{prefix}.0/24", self.network, ok=False)
            if not code:
                self.prefix = prefix
                return
        raise Failure(f"no free network: {error[-500:]}")

    def start(self, name, host, image, *options, command=()):
        # All four are needed for a tunnel in a rootless container: the device, the
        # two capabilities and, on SELinux hosts, label=disable (else EACCES).
        tun = ("--cap-add", "NET_ADMIN", "--cap-add", "NET_RAW", "--device", "/dev/net/tun",
               "--security-opt", "label=disable")
        self.run("run", "-d", "--rm", "--init", "--name", name, "--label", f"{LABEL}={self.id}",
                 "--network", self.network, "--ip", f"{self.prefix}.{host}",
                 "-e", f"LAB_PREFIX={self.prefix}", "-e", f"LAB_TOOL={'podman' if self.podman else 'docker'}",
                 # podman copies the host's proxy settings into containers by default.
                 *(("--http-proxy=false",) if self.podman else ()),
                 # Keys and passwords stay in memory. Elsewhere they would be files of
                 # the container's layer, on this machine's disk.
                 "--tmpfs", "/run/lab:mode=0711", "--tmpfs", "/tmp:mode=1777",
                 *(() if name == self.fakes else tun), *options, image,
                 *(command or ("sleep", "infinity" if self.keep else LIFETIME)))

    def copy(self, folder, target):
        """Copies a folder from the server by pipe, from memory to memory."""
        archive = self.run("exec", self.server, "tar", "-C", "/run/lab", "-c", folder)[1]
        self.run("exec", "-i", target, "sh", "-ec", "mkdir -p /run/lab; tar -C /run/lab -x", data=archive)

    def up(self):
        if not os.path.exists("/dev/net/tun"):
            raise Failure("this machine has no /dev/net/tun")
        server = self.image("server")
        fakes = self.image("fakes")
        file, argument = CLIENTS[self.client_name]
        client = self.image("client", file, argument, f"client-{self.client_name}")
        began = time.monotonic()
        self.start_network()
        self.start(self.server, 10, server, "--hostname", "vpn-server", "--network-alias", "vpn-server",
                   command=(*(() if self.keep else ("timeout", LIFETIME)), "python3", "-u", "/lab/start.py"))
        self.start(self.fakes, 30, fakes, "--network-alias", "vpn-fakes")
        # Without --dns none, resolv.conf is a bind mount and NetworkManager cannot
        # replace it: "could not commit DNS changes ... Device or resource busy".
        # NetworkManager's profiles hold the session of a VPN.
        # The user's runtime folder is in memory on a desktop. A killed product leaves
        # its private key files there until its next start.
        self.start(self.client, 20, client, "--tmpfs", "/etc/NetworkManager/system-connections:mode=0700",
                   "--tmpfs", "/run/user/lab:mode=0700",
                   # The two names resolve from /etc/hosts, whether or not the tool's
                   # DNS answers on a network without a way out.
                   "--add-host", f"vpn-server:{self.prefix}.10", "--add-host", f"vpn-fakes:{self.prefix}.30",
                   *(("--dns", "none") if self.podman else ()))
        state = self.run("exec", self.server, "sh", "-c",
                         "for i in $(seq 450); do [ -e /run/lab/ready ] && break; sleep .1; done; "
                         "cat /run/lab/ready")[1].decode(errors="replace")
        if state != "ok":
            raise Failure(f"the servers did not start: {state}")
        self.copy("share", self.client)
        self.copy("private/server.crt", self.fakes)
        self.copy("private/server.key", self.fakes)
        self.run("exec", "-d", self.fakes, "sh", "/lab/start.sh", f"{self.prefix}.30")
        try:
            self.run("exec", self.fakes, "python3", "-c", WAIT_FOR_PORTS, f"{self.prefix}.30",
                     4501, 4502, 4503, 4504)
        except Failure as error:
            logs = "".join(f"\n{name}:\n" + textwrap.indent(self.fake_log(name), "  ")
                           for name in ("gp", "fortinet", "f5", "nc"))
            raise Failure(f"{error}{logs}") from None
        self.client_run("reset")
        versions = self.run("exec", self.client, "sh", "-c",
                            "openconnect --version | head -1; openvpn --version | head -1 | cut -d' ' -f1,2; "
                            "nmcli --version")[1].decode().split("\n")
        print(f"lab ready in {time.monotonic() - began:.1f} s ({self.tool}, client {self.client_name}: "
              f"{', '.join(v for v in versions if v)})", flush=True)

    def client_run(self, *action, seconds=90):
        # The limit inside ends the clients too; killing "exec" would leave them.
        code, out, error = self.run("exec", self.client, "timeout", "-k", 5, seconds, "python3", "-B",
                                    "/lab/lab.py", *action, seconds=seconds + 20, ok=False)
        if code:
            raise Failure(error or f"exit status {code}")
        return out.decode(errors="replace").strip()

    def install(self, binary):
        self.run("cp", binary.resolve(), f"{self.client}:/opt/rs-termix", seconds=300)
        self.run("exec", self.client, "chmod", "755", "/opt/rs-termix")
        # A binary built for another system fails here, once, and not in every case.
        self.run("exec", self.client, "/opt/rs-termix", "--version")

    def product(self, case):
        """One case of vpn-lab/client/product.py."""
        def requests():
            name = {"nc": "juniper"}.get(protocol, protocol)
            return self.run("exec", self.fakes, "cat", f"/run/lab/fake-{name}.log")[1].decode(errors="replace")

        protocol, path = FAKE_SIGN_INS.get(case, (None, None))
        before = len(requests()) if protocol else 0
        code, out, error = self.run("exec", self.client, "timeout", "-k", 5, PRODUCT_SECONDS, "python3", "-B",
                                    "/lab/product.py", case, seconds=PRODUCT_SECONDS + 20, ok=False)
        if code:
            raise Failure(error or f"exit status {code}")
        if protocol:
            asked = [line for line in requests()[before:].splitlines() if "POST" in line and path in line]
            if not asked:
                raise Failure(f"the fake was never asked for {path}:\n{requests()[before:][-1500:]}")
        return out.decode(errors="replace").strip()

    def keep_logs(self, case):
        """The logs of a failed product case: the next case goes on writing to
        NetworkManager's, and all are gone with the containers. Returns the folder."""
        wanted = json.loads(self.run("exec", self.server, "python3", "-c", LIST_SECRETS)[1])
        self.logs = self.logs or Path(tempfile.mkdtemp(prefix=f"{LABEL}-logs-"))
        folder = self.logs / f"{self.client_name}-{case}"
        folder.mkdir()
        for name in ("nm.log", "polkit.log", "product.log"):
            code, text, _ = self.run("exec", self.client, "cat", f"/tmp/{name}", ok=False)
            if not code:
                for secret in wanted:
                    text = text.replace(secret.encode(), b"[secret]")
                (folder / name).write_bytes(text)
        return folder

    def fake_log(self, protocol):
        name = {"nc": "juniper"}.get(protocol, protocol)
        return self.run("exec", self.fakes, "tail", "-n", 25, f"/run/lab/fake-{name}.log",
                        ok=False)[1].decode(errors="replace")

    def server_log(self, case):
        """The end of the log of the server this case used, if it has one."""
        if LAB[case][0] == "fake":
            return self.fake_log(LAB[case][1])
        if LAB[case][0] in WITHOUT_LOG:
            return ""
        kind, mode = LAB[case][0], (LAB[case] + ("certificate",))[1]
        kind = {"openconnect": "ocserv", "nm-openconnect": "ocserv", "nm-openvpn": "openvpn"}.get(kind, kind)
        mode = {"encrypted-key": "certificate", "non-ascii-password": "password"}.get(mode, mode)
        if LAB[case][0] == "nm-openconnect":
            mode = "password"
        return self.run("exec", self.server, "tail", "-n", 25, f"/run/lab/log/{kind}-{mode}.log",
                        ok=False)[1].decode(errors="replace")

    def check_logs(self):
        """Every case with a server must have a log to show when it fails."""
        cases = [case for case, action in LAB.items() if action[0] not in WITHOUT_LOG]
        missing = [case for case in cases if not self.server_log(case).strip()]
        if missing:
            raise Failure(f"no server log for {', '.join(missing)}")
        return f"found for {len(cases)} cases"

    def check_secrets(self):
        """No password or key in a file of a container's layer, which is on disk."""
        wanted = self.run("exec", self.server, "python3", "-c", LIST_SECRETS)[1]
        for name in (self.server, self.fakes, self.client):
            # The files are in memory at all, so that the search means something.
            self.run("exec", name, "sh", "-ec", "test -n \"$(ls -A /run/lab)\"; "
                     "for i in /run/lab /tmp; do [ $(stat -f -c %T $i) = tmpfs ]; done")
            found = self.run("exec", "-i", name, "python3", "-c", FIND_SECRETS, data=wanted)[1].decode().split("\n")
            if any(found):
                raise Failure(f"secrets on disk in {name}: {', '.join(filter(None, found))}")
        return "no password or key in the files of the three containers"

    # --- removal -----------------------------------------------------------

    def down(self):
        """Removes everything with this run's label. Returns False if something stays."""
        problems = []
        chosen = f"label={LABEL}={self.id}"
        for _ in range(3):
            problems = []
            for find, remove in ((("ps", "-aq"), ("rm", "-f")),
                                 (("network", "ls", "-q"), ("network", "rm"))):
                try:
                    names = self.run(*find, "--filter", chosen)[1].decode().split()
                    if names:
                        if remove[0] == "rm":
                            # At once: "rm -f" alone waits 10 s for each to end.
                            self.run("kill", *names, ok=False)
                        code, _, error = self.run(*remove, *names, ok=False)
                        left = self.run(*find, "--filter", chosen)[1].decode().split()
                        if left:
                            problems.append(f"{' '.join(left)}: {error[-500:]} ({code})")
                except Failure as error:
                    problems.append(str(error))
            if not problems:
                return True
            time.sleep(1)
        for problem in problems:
            print(f"could not remove {problem}", file=sys.stderr)
        return False


# These use no server that writes a log.
WITHOUT_LOG = ("driver", "recovery", "browser", "networkmanager")

LIST_SECRETS = """import json, pathlib
lab = pathlib.Path("/run/lab")
account = json.loads((lab / "share/accounts.json").read_text())
# Not the six digits of "code": they would be found by chance.
wanted = [account[k] for k in ("password", "totp", "nonAsciiPassword", "keyPassphrase", "p12Passphrase")]
# A line from the middle of each key: the first ones are the same for every key.
wanted += [(lambda lines: lines[len(lines) // 2])(p.read_text().splitlines()) for d in ("share", "private") for p in (lab / d).glob("*.key")]
print(json.dumps(wanted))
"""

# Prints the files outside every mount, changed since the container started, that
# hold one of the secrets on stdin.
FIND_SECRETS = """import json, os, sys, time
wanted = [s.encode() for s in json.load(sys.stdin)]
# The start time of process 1, in ticks since the machine booted.
ticks = int(open("/proc/1/stat").read().rsplit(")", 1)[1].split()[19])
age = float(open("/proc/uptime").read().split()[0]) - ticks / os.sysconf("SC_CLK_TCK")
started = time.time() - age - 5
for folder, folders, files in os.walk("/"):
    folders[:] = [f for f in folders if not os.path.ismount(os.path.join(folder, f))]
    for file in files:
        path = os.path.join(folder, file)
        try:
            if os.path.islink(path) or not os.path.isfile(path) or os.stat(path).st_ctime < started:
                continue
            with open(path, "rb") as opened:
                data = opened.read()
        except OSError:
            continue
        if any(s in data for s in wanted):
            print(path)
"""

WAIT_FOR_PORTS = """import socket, sys, time
end = time.time() + 20
for port in sys.argv[2:]:
    while True:
        try:
            socket.create_connection((sys.argv[1], int(port)), 1).close()
            break
        except OSError:
            if time.time() > end:
                sys.exit("the fake on port " + port + " does not answer")
            time.sleep(.1)
"""


def run_cases(lab, names):
    failed = []
    for name in names:
        began = time.monotonic()
        try:
            if name in PRODUCT:
                verdict, detail = "PASS", lab.product(name)
            else:
                check = getattr(lab, DRIVER[name]) if name in DRIVER else lambda: lab.client_run(*LAB[name])
                verdict, detail = "PASS", check()
        except Failure as error:
            verdict, detail = "FAIL", str(error)
            failed.append(name)
            # Only synthetic accounts appear in it.
            with contextlib.suppress(Failure):
                if name in LAB:
                    detail += "\n" + textwrap.indent(lab.server_log(name), "  server: ")
                else:
                    detail = f"({PRODUCT[name]}) {detail}"
            if name in PRODUCT:
                try:
                    detail += f"\nlogs: {lab.keep_logs(name)}"
                except (Failure, OSError) as error:
                    detail += f"\nthe logs could not be kept: {error}"
            # The next case must not fail because of this one.
            try:
                lab.client_run("recover")
            except Failure as error:
                detail += f"\nthe client could not be cleaned, later failures may follow from this: {error}"
        print(f"{verdict} {name} ({time.monotonic() - began:.1f} s): {detail}", flush=True)
    return failed


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("binary", type=Path, help="the rs-termix binary to test")
    parser.add_argument("--client", choices=CLIENTS, default="bookworm",
                        help="the client system; bookworm and trixie are both required for a full test")
    parser.add_argument("--case", action="append", metavar="NAME",
                        help="run only this case; may be given more than once")
    parser.add_argument("--keep", action="store_true", help="leave the containers running")
    options = parser.parse_args()
    if not options.binary.is_file():
        parser.error(f"no binary at {options.binary}")
    # The driver's own checks come after the product cases, to see what those leave.
    known = [*(name for name in LAB if name not in DRIVER), *PRODUCT, *DRIVER]
    for name in options.case or ():
        if name not in known:
            parser.error(f"no case {name!r}. Cases: {', '.join(known)}")
    names = [name for name in known if not options.case or name in options.case]
    tool = container_tool()
    if not tool:
        print("SKIP: neither podman nor docker is installed")
        return 77

    def stop(number, frame):
        raise KeyboardInterrupt

    for number in (signal.SIGTERM, signal.SIGHUP):
        signal.signal(number, stop)
    lab = Lab(tool, options.client, options.keep)
    modules = host_modules()
    failed, removed, interrupted, broken = [], True, False, False
    try:
        lab.up()
        if any(name in PRODUCT for name in names):
            lab.install(options.binary)
        failed = run_cases(lab, names)
    except Failure as error:
        broken = True
        print(f"FAIL lab: {error}", file=sys.stderr)
    except KeyboardInterrupt:
        interrupted = True
        print("interrupted", file=sys.stderr)
    finally:
        if options.keep:
            print(f"kept: {tool} exec -it {lab.client} bash\nremove with: "
                  f"{tool} rm -f {lab.client} {lab.fakes} {lab.server}; {tool} network rm {lab.network}")
        else:
            # A second Ctrl+C must not leave anything behind.
            for number in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
                signal.signal(number, signal.SIG_IGN)
            removed = lab.down()
    # Containers cannot load modules, but a request from inside makes the host
    # kernel do it. Every openvpn of the lab avoids that with --disable-dco.
    loaded = sorted(host_modules() - modules)
    if loaded:
        print(f"note: the host kernel loaded meanwhile: {', '.join(loaded)}")
    if interrupted:
        return 130
    if broken:
        return 1
    product = sum(name in PRODUCT for name in names)
    print(f"{len(names) - len(failed)} of {len(names)} cases passed ({len(names) - product} of the lab, "
          f"{product} of the product)" + (f"; failed: {' '.join(failed)}" if failed else ""))
    return 1 if failed or not removed else 0


if __name__ == "__main__":
    sys.exit(main())
