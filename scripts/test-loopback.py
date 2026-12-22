#!/usr/bin/env python3
"""Real OpenSSH -> encrypted, authenticated synthetic loopback SSH/SFTP test.

Install libraries in a throwaway venv, never in the system Python:
  python3 -m venv /tmp/rs-termix-native/loopback-venv
  /tmp/rs-termix-native/loopback-venv/bin/pip install -r scripts/requirements-test.txt
Run after building the CLI with --identity-file and --known-hosts support:
  /tmp/rs-termix-native/loopback-venv/bin/python scripts/test-loopback.py BINARY

No shell commands are executed by the fixture. It accepts only the ephemeral test
public key for username "synthetic", exposes a temporary chroot through SFTP,
and echoes bounded session input. The HTTP gateway and SSH server bind only to
127.0.0.1 on ephemeral ports. All subprocess configuration and trust are isolated.
"""
import argparse
import asyncio
import base64
import json
import os
from pathlib import Path
import re
import signal
import tempfile

import aiohttp
import asyncssh


class Fixture(asyncssh.SSHServer):
    def __init__(self, expected_key, counters):
        self.expected_key = expected_key
        self.counters = counters

    def begin_auth(self, username):
        return True

    def public_key_auth_supported(self):
        return True

    def validate_public_key(self, username, key):
        valid = username == "synthetic" and key == self.expected_key
        if valid:
            self.counters["key_validations"] += 1
        return valid


async def echo(process, counters):
    counters["shells"] += 1
    counters["commands"].append(process.command)
    process.stdout.write(b"fixture-ready\r\n")
    total = 0
    try:
        while True:
            try:
                data = await process.stdin.read(4096)
            except asyncssh.TerminalSizeChanged as resize:
                if (resize.width, resize.height) == (100, 30):
                    process.stdout.write(b"fixture-resized\r\n")
                continue
            if not data:
                break
            total += len(data)
            if total > 65536:
                process.exit(1)
                return
            process.stdout.write(b"fixture-echo:" + data)
    except (asyncssh.Error, OSError):
        pass
    finally:
        process.exit(0)


def verify_directory_command(command, directory):
    """Decode the literal path received by sshd without executing any input."""
    import shlex
    args = shlex.split(command)
    assert args[:3] == ["exec", "/bin/sh", "-c"] and len(args) == 6
    assert args[4] == "rs-termix"
    assert 'cd -P "$dir" && exec' in args[3]
    literal = directory if directory.startswith("/") else "./" + directory
    assert args[5] == "".join(f"\\0{byte:03o}" for byte in literal.encode())


def environment(home):
    env = {key: os.environ[key] for key in ("PATH", "LANG", "LC_ALL", "SystemRoot") if key in os.environ}
    env.update(HOME=str(home), USERPROFILE=str(home), XDG_CONFIG_HOME=str(home / "config"),
               XDG_DATA_HOME=str(home / "data"), XDG_CACHE_HOME=str(home / "cache"))
    return env


async def startup(proc):
    while True:
        line = await proc.stdout.readline()
        if not line:
            raise RuntimeError("Gateway exited before printing its loopback startup URL")
        # Never print a captured startup line: it contains the bearer credential.
        match = re.search(rb"http://127\.0\.0\.1:(\d+)/?#token=([A-Za-z0-9-]+)", line)
        if match:
            return f"http://127.0.0.1:{int(match[1])}", match[2].decode("ascii")


async def receive_until(ws, marker):
    content = bytearray()
    async with asyncio.timeout(10):
        while marker not in content:
            msg = await ws.receive()
            if msg.type == aiohttp.WSMsgType.BINARY:
                content.extend(msg.data)
            elif msg.type == aiohttp.WSMsgType.TEXT:
                content.extend(msg.data.encode())
            elif msg.type in (aiohttp.WSMsgType.CLOSE, aiohttp.WSMsgType.CLOSED, aiohttp.WSMsgType.ERROR):
                raise AssertionError("Terminal closed before authenticated fixture echo")
            if len(content) > 256 * 1024:
                raise AssertionError("Unexpected excessive terminal output")
    return bytes(content)


async def closed_without_output(ws):
    async with asyncio.timeout(3):
        while True:
            msg = await ws.receive()
            if msg.type in (aiohttp.WSMsgType.CLOSE, aiohttp.WSMsgType.CLOSED, aiohttp.WSMsgType.ERROR):
                return
            assert msg.type not in (aiohttp.WSMsgType.BINARY, aiohttp.WSMsgType.TEXT), "Rejected ticket produced terminal output"


async def verify(binary, root):
    chroot = root / "remote"
    home = root / "home"
    chroot.mkdir()
    home.mkdir()
    client = asyncssh.generate_private_key("ssh-ed25519")
    server_key = asyncssh.generate_private_key("ssh-ed25519")
    identity = root / "ephemeral-identity"
    identity.write_bytes(client.export_private_key("openssh"))
    identity.chmod(0o600)
    counters = {"key_validations": 0, "shells": 0, "commands": []}
    listener = await asyncssh.create_server(
        lambda: Fixture(client.convert_to_public(), counters), "127.0.0.1", 0,
        server_host_keys=[server_key], encoding=None,
        process_factory=lambda process: echo(process, counters),
        sftp_factory=lambda channel: asyncssh.SFTPServer(channel, chroot=str(chroot)),
        allow_scp=False, login_timeout=10)
    ssh_port = listener.get_port()
    known_hosts = root / "known_hosts"
    known_hosts.write_bytes(f"[127.0.0.1]:{ssh_port} ".encode() + server_key.export_public_key("openssh"))
    known_hosts.chmod(0o600)
    proc = None
    try:
        proc = await asyncio.create_subprocess_exec(
            str(binary), "--db", str(root / "synthetic.sqlite3"),
            "--identity-file", str(identity), "--known-hosts", str(known_hosts),
            "serve", "--port", "0", "--enable-terminal",
            env=environment(home), stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.STDOUT,
            start_new_session=True)
        base, token = await asyncio.wait_for(startup(proc), 15)
        auth = {"Authorization": f"Bearer {token}", "Origin": base}
        timeout = aiohttp.ClientTimeout(total=15)
        async with aiohttp.ClientSession(timeout=timeout, trust_env=False) as session:
            async def request(method, path, expected=200, body=None, headers=None):
                async with session.request(method, base + path, json=body,
                                           headers=auth if headers is None else headers) as response:
                    result = await response.json()
                    assert response.status == expected, f"{method} {path}: expected HTTP {expected}, got {response.status}"
                    return result

            await request("GET", "/api/hosts", 401, headers={})
            await request("GET", "/api/hosts", 403, headers={**auth, "Host": "localhost:1"})
            await request("GET", "/api/hosts", 403, headers={**auth, "Origin": "http://127.0.0.1:1"})
            host = await request("POST", "/api/hosts", 201, dict(
                name="Authenticated loopback fixture", address="127.0.0.1", port=ssh_port,
                username="synthetic", folder="", tags=["synthetic"], pinned=False))
            fields = dict(host_id=host["id"], address="127.0.0.1", port=ssh_port,
                          username="synthetic", protocol="sftp", password="", data="", replace=False)

            async def files(action, path, expected=200, **extra):
                return await request("POST", "/api/files", expected,
                                     {**fields, "action": action, "path": path, **extra})

            await files("list", "/", 200)
            await files("mkdir", "/folder with spaces")
            await files("mkdir", "/folder with spaces")
            payload = b"\x00\xffsynthetic authenticated encrypted transfer\r\n" + "café 界".encode()
            path = "/folder with spaces/Unicode café.bin"
            encoded = base64.b64encode(payload).decode()
            await files("upload", path, data=encoded)
            await files("upload", path, 409, data=base64.b64encode(b"must not replace").decode())
            reply = await files("download", path)
            assert base64.b64decode(reply["data"], validate=True) == payload
            listing = await files("list", "/folder with spaces")
            assert any(e["name"] == "Unicode café.bin" and e["size"] == len(payload)
                       and not e["directory"] for e in listing["entries"])
            parent = chroot / "folder with spaces"
            (parent / "Unicode café (2).bin").write_bytes(b"other upload")
            link = parent / "Unicode café (3).bin"
            link.symlink_to("Unicode café.bin")
            copy = base64.b64encode(b"kept separately").decode()
            await files("upload_copy", path, 400, data=copy, replace=True)
            await files("upload_copy", path, 400, data=copy, protocol="ftp")
            saved = await files("upload_copy", path, data=copy)
            assert saved["saved_path"] == "/folder with spaces/Unicode café (4).bin"
            assert (parent / "Unicode café (4).bin").read_bytes() == b"kept separately"
            assert (parent / "Unicode café (2).bin").read_bytes() == b"other upload"
            assert link.is_symlink() and link.read_bytes() == payload
            replacement = b"explicit replacement only"
            await files("upload", path, replace=True, data=base64.b64encode(replacement).decode())
            assert base64.b64decode((await files("download", path))["data"]) == replacement
            assert (chroot / "folder with spaces/Unicode café.bin").read_bytes() == replacement
            await files("list", "/", 400, address="192.0.2.123")

            ticket_body = {"hostId": host["id"], "expected": {
                "address": "127.0.0.1", "port": ssh_port, "username": "synthetic"}}
            async def ticket(**extra):
                return (await request("POST", "/api/terminal-ticket", body={**ticket_body, **extra}))["ticket"]

            ws_url = base.replace("http://", "ws://") + "/api/terminal/" + host["id"]
            for headers in ({"Origin": "http://127.0.0.1:1"}, {"Origin": base, "Host": "localhost:1"}, {}):
                try:
                    async with session.ws_connect(ws_url, headers=headers):
                        raise AssertionError("WebSocket accepted invalid Host/Origin")
                except aiohttp.WSServerHandshakeError as error:
                    assert error.status == 403
            used_ticket = await ticket()
            async with session.ws_connect(ws_url, headers={"Origin": base}) as ws:
                await ws.send_str(used_ticket)
                await receive_until(ws, b"fixture-ready")
                await ws.send_str(json.dumps({"cols": 100, "rows": 30}))
                await receive_until(ws, b"fixture-resized")
                await ws.send_bytes(b"synthetic-marker-7821\r")
                await receive_until(ws, b"fixture-echo:synthetic-marker-7821")
            # The exact same one-use ticket cannot open a second SSH session.
            before = counters["shells"]
            async with session.ws_connect(ws_url, headers={"Origin": base}) as ws:
                await ws.send_str(used_ticket)
                await closed_without_output(ws)
            assert counters["shells"] == before
            # A newly issued ticket is bound to its host ID, including failures.
            bound = await ticket()
            wrong_url = base.replace("http://", "ws://") + "/api/terminal/wrong-synthetic-host"
            async with session.ws_connect(wrong_url, headers={"Origin": base}) as ws:
                await ws.send_str(bound)
                await closed_without_output(ws)
            async with session.ws_connect(ws_url, headers={"Origin": base}) as ws:
                await ws.send_str(bound)
                await closed_without_output(ws)
            assert counters["shells"] == before
            assert counters["key_validations"] > 0 and counters["shells"] == 1
            assert counters["commands"] == [None]
            folder = "/folder with spaces/owner's 雪"
            await files("mkdir", folder)
            bookmark = {"host_id":host["id"], **ticket_body["expected"], "action":"save", "path":folder}
            paths = (await request("POST", "/api/bookmarks", body=bookmark))["paths"]
            assert paths == [folder]
            async with session.ws_connect(ws_url, headers={"Origin": base}) as ws:
                await ws.send_str(await ticket(directory=paths[0]))
                await receive_until(ws, b"fixture-ready")
                verify_directory_command(counters["commands"][-1], folder)
                await ws.send_bytes(b"folder-marker\r")
                await receive_until(ws, b"fixture-echo:folder-marker")
            # A ticket minted just before an endpoint change must not open a PTY.
            stale = await ticket(directory=folder)
            await request("PUT", "/api/hosts/" + host["id"], body={**host, "username":"changed"})
            await request("POST", "/api/bookmarks", 409, body=bookmark)
            async with session.ws_connect(ws_url, headers={"Origin": base}) as ws:
                await ws.send_str(stale)
                await receive_until(ws, b"Host changed")
                await closed_without_output(ws)
            assert counters["shells"] == 2
            print(json.dumps({"result": "passed", "transport": "authenticated encrypted loopback SSH/SFTP",
                              "checks": ["API bearer", "Host and Origin", "SFTP list/mkdir/idempotence",
                                         "binary Unicode-path upload/download", "409 no-clobber", "explicit replace",
                                         "stale saved-host rejection", "PTY WebSocket echo", "resize control",
                                         "single-use host-bound ticket", "SFTP keep both with occupied file and link",
                                         "saved directory PTY", "stale ticket rejected before SSH"],
                              "authenticated_shells": counters["shells"]}), flush=True)
    finally:
        if proc is not None:
            try:
                os.killpg(proc.pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
            try:
                await asyncio.wait_for(proc.wait(), 3)
            except TimeoutError:
                try:
                    os.killpg(proc.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                await proc.wait()
        listener.close()
        await listener.wait_closed()


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("binary", type=Path)
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="rs-termix-loopback-") as directory:
        asyncio.run(asyncio.wait_for(verify(binary, Path(directory)), 90))


if __name__ == "__main__":
    main()
