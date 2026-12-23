#!/usr/bin/env python3
"""Exercise save → load with one synthetic image on an ephemeral GitHub runner.

Never start containers, read user credentials, pull from a registry, or clean
up unrelated images. The job runner and its Docker engine are discarded by CI.
"""
import asyncio
import importlib.util
import io
import os
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import uuid

import aiohttp

spec = importlib.util.spec_from_file_location("loopback", Path(__file__).with_name("test-loopback.py"))
loopback = importlib.util.module_from_spec(spec)
spec.loader.exec_module(loopback)


async def exercise(binary, directory):
    root = Path(directory)
    env = loopback.environment(root)
    tag = f"rs-termix-fixture-{uuid.uuid4().hex}:local"

    def docker(*args, data=None):
        return subprocess.check_output(
            ["docker", "--context", "default", "image", *args], env=env, input=data, timeout=60
        ).decode().strip()

    # The only file is inert random test data. No Dockerfile or registry is involved.
    content = os.urandom(9 * 1024 * 1024)
    raw = io.BytesIO()
    with tarfile.open(fileobj=raw, mode="w") as tar:
        member = tarfile.TarInfo("fixture.bin")
        member.size = len(content)
        tar.addfile(member, io.BytesIO(content))
    docker("import", "-", tag, data=raw.getvalue())
    image = docker("inspect", "--format", "{{.Id}}", tag)
    proc = await asyncio.create_subprocess_exec(
        str(binary), "--db", str(root / "db.sqlite"), "serve", "--port", "0", "--enable-docker",
        env=env, stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.STDOUT
    )
    try:
        address, token = await asyncio.wait_for(loopback.startup(proc), 20)
        headers = {"Authorization": "Bearer " + token, "Origin": address}
        async with aiohttp.ClientSession(headers=headers, trust_env=False) as client:
            async def request(op, ticket=None):
                async with client.post(address + "/api/docker", json={
                    "host": None, "op": op, "ticket": ticket
                }) as response:
                    data = await response.json()
                    assert response.status == 200, (response.status, data.get("error"))
                    return data

            async def reviewed(op):
                preview = await request(op)
                assert preview["ticket"] and not preview["running"]
                result = await request(op, preview["ticket"])
                async with asyncio.timeout(90):
                    while result["running"]:
                        await asyncio.sleep(.1)
                        result = await request({"action": "status", "job": result["job"]})
                assert result["detail"].startswith("Completed."), result["detail"]

            rows = (await request({"action": "list"}))["rows"]
            assert any(row["id"] == image and tag in row["name"] for row in rows)
            await reviewed({"action": "backup", "id": image, "local": True, "remote": False})
            archives = (await request({"action": "backups"}))["rows"]
            assert len(archives) == 1 and archives[0]["image"] == image
            filename = archives[0]["id"]
            assert (root / "docker-backups" / filename).stat().st_size > 8 * 1024 * 1024
            # Only remove the unique tag we just created on the disposable CI daemon.
            assert docker("inspect", "--format", "{{.Id}}", tag) == image
            docker("rm", tag)
            assert all(row["id"] != image for row in (await request({"action": "list"}))["rows"])
            await reviewed({"action": "restore", "file": filename, "remote": False})
            assert docker("inspect", "--format", "{{.Id}}", image) == image
            print("Docker Engine saved and restored the disposable image by immutable ID.")
    finally:
        if proc.returncode is None:
            proc.terminate()
            await asyncio.wait_for(proc.wait(), 10)


if __name__ == "__main__":
    if os.getenv("GITHUB_ACTIONS") != "true" or os.getenv("RUNNER_ENVIRONMENT") != "github-hosted":
        raise SystemExit("Requires a disposable GitHub-hosted runner")
    with tempfile.TemporaryDirectory(prefix="rs-termix-engine-") as directory:
        asyncio.run(exercise(Path(sys.argv[1]).resolve(strict=True), directory))
