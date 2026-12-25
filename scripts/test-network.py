#!/usr/bin/env python3
"""Isolated authenticated SSH forwarding integration test, once per SSH engine.

Run: /tmp/rs-termix-native/loopback-venv/bin/python -B scripts/test-network.py BINARY [--ssh-engine system]
Uses ephemeral keys, a temporary HOME/database, and loopback listeners only.
No VPN helper or external service is contacted.
"""
import argparse
import asyncio
import importlib.util
import json
import os
from pathlib import Path
import signal
import socket
import tempfile

import aiohttp
import asyncssh

_spec = importlib.util.spec_from_file_location("loopback_fixture", Path(__file__).with_name("test-loopback.py"))
loopback = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(loopback)


class ForwardFixture(loopback.Fixture):
    def __init__(self, key, counters, echo_port):
        super().__init__(key, counters)
        self.echo_port = echo_port

    def connection_made(self, conn):
        self.counters["connections"].append(conn)

    def auth_completed(self):
        self.counters["logins"] += 1

    def connection_requested(self, dest_host, dest_port, orig_host, orig_port):
        # Local and SOCKS requests can reach only this test's echo listener.
        return dest_host == "127.0.0.1" and dest_port == self.echo_port

    def server_requested(self, listen_host, listen_port):
        # Reverse listeners may bind only loopback, on a high port.
        return listen_host == "127.0.0.1" and 1024 <= listen_port <= 65535


def free_port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


async def echo(reader, writer):
    try:
        async with asyncio.timeout(5):
            data = await reader.read(1024)
            writer.write(data)
            await writer.drain()
    except (OSError, TimeoutError):
        pass
    finally:
        writer.close()
        await writer.wait_closed()


async def roundtrip(port, target=None):
    async with asyncio.timeout(5):
        reader, writer = await asyncio.open_connection("127.0.0.1", port)
        try:
            if target is not None:
                writer.write(b"\x05\x01\x00")
                await writer.drain()
                assert await reader.readexactly(2) == b"\x05\x00", "SOCKS authentication method"
                writer.write(b"\x05\x01\x00\x01\x7f\x00\x00\x01" + target.to_bytes(2, "big"))
                await writer.drain()
                header = await reader.readexactly(4)
                assert header[:3] == b"\x05\x00\x00", "SOCKS CONNECT rejected"
                if header[3] == 1:
                    await reader.readexactly(4)
                elif header[3] == 4:
                    await reader.readexactly(16)
                else:
                    assert header[3] == 3
                    await reader.readexactly((await reader.readexactly(1))[0])
                await reader.readexactly(2)
            payload = b"synthetic-forwarding-echo-7821"
            writer.write(payload)
            await writer.drain()
            assert await reader.readexactly(len(payload)) == payload
        finally:
            writer.close()
            await writer.wait_closed()


async def released(port):
    async with asyncio.timeout(10):
        while True:
            try:
                with socket.socket() as sock:
                    # OpenSSH sets SO_REUSEADDR. Ignore completed TCP sessions
                    # in TIME_WAIT, while still ruling out a live listener.
                    sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
                    sock.bind(("127.0.0.1", port))
                    sock.listen()
                return
            except OSError:
                await asyncio.sleep(0.05)


async def verify(binary, root, engine, browser, screenshots):
    home = root / "home"
    home.mkdir()
    client = asyncssh.generate_private_key("ssh-ed25519")
    server_key = asyncssh.generate_private_key("ssh-ed25519")
    identity = root / "identity"
    identity.write_bytes(client.export_private_key("openssh"))
    identity.chmod(0o600)
    counters = {"key_validations": 0, "shells": 0, "commands": [], "logins": 0, "connections": []}
    echo_server = await asyncio.start_server(echo, "127.0.0.1", 0)
    echo_port = echo_server.sockets[0].getsockname()[1]
    async def serve(key, port=0):
        return await asyncssh.create_server(
            lambda: ForwardFixture(client.convert_to_public(), counters, echo_port),
            "127.0.0.1", port, server_host_keys=[key], login_timeout=10)

    ssh = await serve(server_key)
    ssh_port = ssh.get_port()

    async def restart_ssh(key):
        """The same address with another host key. Every connection is dropped."""
        nonlocal ssh
        ssh.close()
        for conn in counters["connections"]:
            conn.abort()
        counters["connections"].clear()
        await ssh.wait_closed()
        ssh = await serve(key, ssh_port)

    known_hosts = root / "known_hosts"
    known_hosts.write_bytes(f"[127.0.0.1]:{ssh_port} ".encode() + server_key.export_public_key("openssh"))
    known_hosts.chmod(0o600)
    proc = None
    try:
        proc = await asyncio.create_subprocess_exec(
            str(binary), "--db", str(root / "synthetic.sqlite3"),
            *loopback.engine_flags(engine, identity, known_hosts),
            "serve", "--port", "0", "--enable-terminal",
            env=loopback.environment(home), stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.STDOUT, start_new_session=True)
        base, token = await asyncio.wait_for(loopback.startup(proc), 15)
        auth = {"Authorization": f"Bearer {token}", "Origin": base}
        async with aiohttp.ClientSession(timeout=aiohttp.ClientTimeout(total=15), trust_env=False) as session:
            async def post(path, body, rejected=False):
                async with session.post(base + path, json=body, headers=auth) as response:
                    result = await response.json()
                    if rejected:
                        assert response.status >= 400 and isinstance(result.get("error"), str)
                    else:
                        assert 200 <= response.status < 300, f"{path}: HTTP {response.status}"
                    return result

            async def network(action, **fields):
                return await post("/api/network", {"action": action, **fields})

            async def row_for(profile_id):
                rows = (await network("list"))["rows"]
                return next(r for r in rows if r["profile"]["id"] == profile_id)

            async def settled(profile_id, state):
                async with asyncio.timeout(15):
                    while True:
                        row = await row_for(profile_id)
                        if row["state"] == state:
                            return row
                        assert row["state"] != "failed" or state == "failed", "Tunnel failed before expected state"
                        await asyncio.sleep(0.05)

            host = await post("/api/hosts", dict(name="Synthetic forwarding SSH", address="127.0.0.1",
                              port=ssh_port, username="synthetic", folder="", tags=[], pinned=False,
                              **loopback.host_key_login(engine, client)))
            trust = loopback.Trust(engine, session, base, token, server_key)
            endpoint = {k: host[k] for k in ("id", "address", "port", "username")}
            status = await network("list")
            assert status["tunnelsEnabled"] and status["rows"] == []

            async def save(kind, port, name=None):
                spec = dict(name=name or f"Synthetic {kind}", kind=kind, host=endpoint,
                            listenPort=port, target="" if kind == "dynamic" else "127.0.0.1",
                            targetPort=0 if kind == "dynamic" else echo_port,
                            gateway="", protocol="", username="")
                result = await network("save", spec=spec)
                return next(r for r in result["rows"] if r["profile"]["spec"]["name"] == spec["name"])

            async def start(row, rejected=False):
                p = row["profile"]
                return await post("/api/network", dict(action="start", id=p["id"], revision=p["revision"], review=row["review"]), rejected)

            async def stop(row):
                p = row["profile"]
                await network("stop", id=p["id"], revision=p["revision"])
                await settled(p["id"], "stopped")
                await released(p["spec"]["listenPort"])

            ports = set()
            def unique_port():
                while True:
                    port = free_port()
                    if port not in ports and port not in (echo_port, ssh_port):
                        ports.add(port)
                        return port

            for kind in ("local", "remote", "dynamic"):
                port = unique_port()
                row = await save(kind, port)
                await start(row)
                running = settled(row["profile"]["id"], "running")
                running = await (trust.first_use(running, "tunnel") if kind == "local" else running)
                assert running["running"]
                # Only the built-in engine counts traffic.
                assert (running.get("traffic") is not None) == (engine == "builtin")
                await roundtrip(port, echo_port if kind == "dynamic" else None)
                await start(running, rejected=True)
                # Active definitions cannot be replaced, removed or stopped by
                # a request for a different reviewed revision.
                p = running["profile"]
                for action in ("save", "remove", "stop"):
                    fields = dict(action=action, id=p["id"], revision=p["revision"])
                    if action == "save":
                        fields["spec"] = p["spec"]
                    elif action == "stop":
                        fields["revision"] = "stale"
                    await post("/api/network", fields, rejected=True)
                # A separate definition cannot steal an owned listener.
                conflict = await save(kind, port, f"Conflicting {kind}")
                await start(conflict, rejected=True)
                await stop(running)
                # Restart proves stop released both the process and the listener.
                await start(await row_for(row["profile"]["id"]))
                await settled(row["profile"]["id"], "running")
                await roundtrip(port, echo_port if kind == "dynamic" else None)
                await stop(row)

            # A listener owned outside the manager is detected without stealing it.
            async with await asyncio.start_server(echo, "127.0.0.1", 0) as occupied:
                occupied_port = occupied.sockets[0].getsockname()[1]
                row = await save("local", occupied_port, "Occupied listener")
                p = row["profile"]
                async with session.post(base + "/api/network", json=dict(action="start", id=p["id"], revision=p["revision"], review=row["review"]), headers=auth) as response:
                    reply = await response.json()
                    if response.status >= 400:
                        assert isinstance(reply.get("error"), str)
                    else:
                        await settled(p["id"], "failed")
                await roundtrip(occupied_port)
                row = await save("remote", occupied_port, "Remote listener refused")
                await start(row)
                await settled(row["profile"]["id"], "failed")
                await roundtrip(occupied_port)

            # A different server key must fail without learning the new key or
            # opening a listener.
            if engine == "system":
                # Change only the throwaway fixture trust file.
                original = known_hosts.read_bytes()
                mismatch = f"[127.0.0.1]:{ssh_port} ".encode() + client.export_public_key("openssh")
                known_hosts.write_bytes(mismatch)
                try:
                    port = unique_port()
                    row = await save("local", port, "Changed host key")
                    await start(row)
                    failed = await settled(row["profile"]["id"], "failed")
                    assert not failed["running"] and known_hosts.read_bytes() == mismatch
                    assert str(known_hosts) not in failed["detail"]
                    await released(port)
                finally:
                    known_hosts.write_bytes(original)
            else:
                # Trust lives in the catalog and a verified connection is shared,
                # so change the server itself, under a running tunnel. Neither its
                # automatic reconnect nor a new start may accept or ask about the key.
                async def changed(row):
                    failed = await settled(row["profile"]["id"], "failed")
                    assert not failed["running"] and failed["code"] == "host-key-changed", failed
                    key = failed["hostKey"]
                    assert key["offered"]["fingerprint"] == client.get_fingerprint(), key
                    assert [k["fingerprint"] for k in key["stored"]] == [server_key.get_fingerprint()], key
                    await trust.finish(host["id"])
                    await released(row["profile"]["spec"]["listenPort"])

                live = await save("local", unique_port(), "Running when the key changes")
                await start(live)
                await settled(live["profile"]["id"], "running")
                await roundtrip(live["profile"]["spec"]["listenPort"])
                await restart_ssh(client)
                await changed(live)
                row = await save("local", unique_port(), "Changed host key")
                await start(row)
                await changed(row)
                assert counters["logins"] == 1, "All tunnels share one connection"
                # The original key is still trusted, without a new question.
                await restart_ssh(server_key)
                await start(await row_for(row["profile"]["id"]))
                await settled(row["profile"]["id"], "running")
                await roundtrip(row["profile"]["spec"]["listenPort"])
                await stop(await row_for(row["profile"]["id"]))

            if browser:
                script = Path(__file__).resolve().parents[1] / "apps/web/tests/network-live.mjs"
                env = loopback.environment(home)
                if os.environ.get("CHROME_PATH"):
                    env["CHROME_PATH"] = os.environ["CHROME_PATH"]
                worker = await asyncio.create_subprocess_exec(
                    "node", str(script), stdin=asyncio.subprocess.PIPE, env=env)
                payload = {"url": base + "#token=" + token, "listen": unique_port(),
                           "target": echo_port, "screens": str(screenshots) if screenshots else None}
                await worker.communicate(json.dumps(payload).encode())
                assert worker.returncode == 0
                await released(payload["listen"])

            shutdown_ports = []
            for kind in ("local", "remote", "dynamic"):
                port = unique_port()
                row = await save(kind, port, f"Shutdown {kind}")
                await start(row)
                await settled(row["profile"]["id"], "running")
                await roundtrip(port, echo_port if kind == "dynamic" else None)
                shutdown_ports.append(port)
            if engine == "system":
                assert counters["key_validations"] >= 6
            else:
                assert counters["logins"] == 2, counters["logins"]
            await trust.finish(host["id"])
            assert counters["shells"] == 0 and counters["commands"] == []
            # Signal the gateway alone; killing its process group would hide leaks.
            proc.send_signal(signal.SIGTERM)
            await asyncio.wait_for(proc.wait(), 15)
            for port in shutdown_ports:
                await released(port)
    finally:
        if proc and proc.returncode is None:
            proc.terminate()
            try:
                await asyncio.wait_for(proc.wait(), 10)
            except TimeoutError:
                proc.kill()
                await proc.wait()
        ssh.close()
        await ssh.wait_closed()
        echo_server.close()
        await echo_server.wait_closed()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    loopback.add_engine_option(parser)
    parser.add_argument("--browser", action="store_true", help="Use Chrome to verify the embedded Network UI")
    parser.add_argument("--screenshots", type=Path, help="Existing directory for synthetic browser captures")
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="rs-termix-network-") as directory:
        asyncio.run(verify(binary, Path(directory), args.ssh_engine, args.browser, args.screenshots))
    print(f"[{args.ssh_engine}] Authenticated local, reverse and SOCKS forwarding, changed keys, port conflicts, stop and SIGTERM cleanup passed")


if __name__ == "__main__":
    main()
