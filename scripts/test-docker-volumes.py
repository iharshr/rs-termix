#!/usr/bin/env python3
"""Real volume round trip, restricted to disposable GitHub-hosted engines.

Creates UUID-named fixture volumes only. Never removes a volume or image; the
runner discards them. Pulls official alpine:3.22 once and leaves it for later CI.
"""
import asyncio
import importlib.util
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import uuid

import aiohttp

spec = importlib.util.spec_from_file_location("loopback", Path(__file__).with_name("test-loopback.py"))
loopback = importlib.util.module_from_spec(spec)
spec.loader.exec_module(loopback)


async def exercise(binary, directory):
    root = Path(directory)
    env = loopback.environment(root)
    token = uuid.uuid4().hex
    source = f"rs-termix-volume-{token}"
    destination = f"rs-termix-restored-{token}"
    writer = None

    def docker(*args, data=None):
        return subprocess.check_output(
            ["docker", "--context", "default", *args], env=env, input=data, timeout=120
        )

    def mount(name, readonly=False):
        return f"type=volume,src={name},dst=/volume,volume-nocopy" + (",readonly" if readonly else "")

    def read_bytes(name):
        return docker("run", "--rm", "--pull=never", "--network", "none", "--read-only",
                      "--mount", mount(name, True), "alpine:3.22", "cat", "/volume/fixture.bin")

    # Explicit registry access is CI setup only. Runtime operations use this cache.
    docker("pull", "alpine:3.22")
    existing = docker("volume", "ls", "--format", "{{.Name}}").decode().splitlines()
    assert source not in existing and destination not in existing
    docker("volume", "create", "--label", f"rs-termix.fixture={token}", source)
    content = os.urandom(1024 * 1024 + 37)
    docker("run", "--rm", "--pull=never", "--network", "none", "--read-only", "-i",
           "--mount", mount(source), "alpine:3.22", "sh", "-c",
           "cat > /volume/fixture.bin", data=content)
    assert read_bytes(source) == content
    proc = await asyncio.create_subprocess_exec(
        str(binary), "--db", str(root / "db.sqlite"), "serve", "--port", "0", "--enable-docker",
        env=env, stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.STDOUT
    )
    try:
        address, auth = await asyncio.wait_for(loopback.startup(proc), 20)
        headers = {"Authorization": "Bearer " + auth, "Origin": address}
        async with aiohttp.ClientSession(headers=headers, trust_env=False) as client:
            async def request(op, ticket=None, ok=True):
                async with client.post(address + "/api/docker", json={
                    "host": None, "op": op, "ticket": ticket
                }) as response:
                    result = await response.json()
                    if ok:
                        assert response.status == 200, (response.status, result.get("error"))
                    else:
                        assert response.status != 200, result
                    return result

            async def reviewed(op, success=True):
                preview = await request(op)
                assert preview["ticket"] and not preview["running"]
                result = await request(op, preview["ticket"])
                async with asyncio.timeout(120):
                    while result["running"]:
                        await asyncio.sleep(.1)
                        result = await request({"action": "status", "job": result["job"]})
                assert result["detail"].startswith("Completed.") == success, result["detail"]
                return result

            rows = (await request({"action": "volumes"}))["rows"]
            assert any(row["kind"] == "volume" and row["id"] == source for row in rows)
            backup = {"action": "volumebackup", "name": source, "local": True,
                      "remote": False, "live": False}
            writer = docker("run", "--rm", "--pull=never", "--network", "none", "--read-only",
                            "-d", "--label", f"rs-termix.fixture={token}", "--mount", mount(source),
                            "alpine:3.22", "sleep", "300").decode().strip()
            await reviewed(backup, success=False)
            assert not (await request({"action": "backups"}))["rows"]
            assert docker("container", "inspect", "--format",
                          '{{index .Config.Labels "rs-termix.fixture"}}', writer).decode().strip() == token
            docker("container", "stop", writer)
            writer = None
            await reviewed(backup)
            rows = (await request({"action": "backups"}))["rows"]
            assert len(rows) == 1 and rows[0]["kind"] == "vol_local", rows
            filename = rows[0]["id"]
            assert (root / "docker-backups" / filename).stat().st_size > len(content)
            restore = {"action": "volumerestore", "file": filename, "remote": False,
                       "name": destination}
            await reviewed(restore)
            assert read_bytes(destination) == content
            assert read_bytes(source) == content
            await reviewed(restore, success=False)  # Never overwrite the existing destination.
            assert read_bytes(destination) == content
            for bad in ["../escape", "bad,name", "$(touch nope)", "-option"]:
                await request({**restore, "name": bad}, ok=False)
            await request({**restore, "file": "../archive.tar"}, ok=False)
            print("Docker named volume archive restored exact bytes into a new volume; writer and name guards passed.")
    finally:
        if writer:
            label = docker("container", "inspect", "--format",
                           '{{index .Config.Labels "rs-termix.fixture"}}', writer).decode().strip()
            assert label == token
            docker("container", "stop", writer)
        if proc.returncode is None:
            proc.terminate()
            await asyncio.wait_for(proc.wait(), 10)


if __name__ == "__main__":
    if os.getenv("GITHUB_ACTIONS") != "true" or os.getenv("RUNNER_ENVIRONMENT") != "github-hosted":
        raise SystemExit("Requires a disposable GitHub-hosted runner")
    with tempfile.TemporaryDirectory(prefix="rs-termix-volumes-") as directory:
        asyncio.run(exercise(Path(sys.argv[1]).resolve(strict=True), directory))
