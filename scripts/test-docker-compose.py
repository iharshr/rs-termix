#!/usr/bin/env python3
"""Exercise reviewed Compose recovery using only disposable GitHub runner resources."""
import asyncio
import importlib.util
import json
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
    project = "termix" + uuid.uuid4().hex
    registry = project + "-registry"
    compose = root / "compose.yaml"
    proc = None
    created_registry = False
    started_compose = False

    def docker(*args, timeout=120):
        return subprocess.check_output(
            ["docker", "--context", "default", *args], env=env,
            timeout=timeout,
        ).decode().strip()

    def inspect(service):
        container = docker("compose", "-p", project, "-f", str(compose), "ps", "-q", service)
        assert container, service
        return json.loads(docker("inspect", container))[0]

    def identity(service):
        item = inspect(service)
        return item["Id"], item["Image"]

    try:
        docker("pull", "registry:2")
        docker("pull", "alpine:3.22")
        docker("run", "-d", "--name", registry, "--label", "rs-termix.fixture=" + project,
               "-p", "127.0.0.1::5000", "registry:2")
        created_registry = True
        ports = json.loads(docker("inspect", registry))[0]["NetworkSettings"]["Ports"]["5000/tcp"]
        assert len(ports) == 1 and ports[0]["HostIp"] == "127.0.0.1", ports
        tag = "127.0.0.1:" + ports[0]["HostPort"] + "/" + project + ":test"
        # Registry startup is asynchronous; retry only the readiness probe.
        async with aiohttp.ClientSession(trust_env=False) as probe:
            async with asyncio.timeout(30):
                while True:
                    try:
                        async with probe.get("http://" + tag.split("/")[0] + "/v2/") as response:
                            if response.status == 200:
                                break
                    except aiohttp.ClientError:
                        pass
                    await asyncio.sleep(.25)

        def publish(version, marker="healthy"):
            context = root / ("image-" + version)
            context.mkdir()
            (context / "Dockerfile").write_text(
                "FROM alpine:3.22\nLABEL rs-termix.fixture=" + project + "\n"
                "LABEL rs-termix.version=" + version + "\nCOPY marker /marker\n"
            )
            (context / "marker").write_text(marker + "\n")
            # This runner also acts as the publisher. Keep a versioned reference
            # so moving the registry's test tag cannot prune the running build.
            docker("build", "-t", tag, "-t", tag.rsplit(":", 1)[0] + ":" + version, str(context))
            image = docker("image", "inspect", "--format", "{{.Id}}", tag)
            docker("push", tag)
            return image

        first = publish("one")
        compose.write_text(
            "services:\n"
            "  app:\n"
            f"    image: {tag}\n"
            "    command: ['sleep', '1200']\n"
            "    stop_grace_period: 1s\n"
            "    healthcheck:\n"
            "      test: ['CMD-SHELL', 'test \"$(cat /marker)\" = healthy']\n"
            "      interval: 1s\n      timeout: 1s\n      retries: 2\n"
            "  sentinel:\n"
            "    image: alpine:3.22\n"
            "    command: ['sleep', '1200']\n"
            "    stop_grace_period: 1s\n"
        )
        original_file = compose.read_text()
        print("Starting disposable Compose project on the runner",flush=True)
        started_compose = True
        docker("compose", "-p", project, "-f", str(compose), "up", "-d", "--wait", "--wait-timeout", "45")
        sentinel = identity("sentinel")
        assert inspect("app")["State"]["Health"]["Status"] == "healthy"
        proc = await asyncio.create_subprocess_exec(
            str(binary), "--db", str(root / "db.sqlite"), "serve", "--port", "0", "--enable-docker",
            env=env, stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.STDOUT,
        )
        address, token = await asyncio.wait_for(loopback.startup(proc), 20)
        headers = {"Authorization": "Bearer " + token, "Origin": address}
        async with aiohttp.ClientSession(headers=headers, trust_env=False) as client:
            async def request(op, ticket=None, allow_error=False):
                async with client.post(address + "/api/docker", json={
                    "host": None, "op": op, "ticket": ticket,
                }) as response:
                    result = await response.json()
                    if allow_error and response.status != 200:
                        return {"detail": result.get("error", ""), "rejected": True}
                    assert response.status == 200, (response.status, result.get("error"))
                    return result

            async def finish(result):
                async with asyncio.timeout(180):
                    while result.get("running", False):
                        await asyncio.sleep(.25)
                        result = await request({"action": "status", "job": result["job"]})
                return result

            async def service():
                rows = (await request({"action": "compose"}))["rows"]
                row = next(row for row in rows if row["name"] == project + " / app")
                assert row["kind"] == "service" and row["file"] == str(compose)
                assert row["id"] == identity("app")[0]
                assert isinstance(row["recovery"], bool)
                return row

            def deploy(row):
                return {"action": "deploy", "id": row["id"], "file": row["file"],
                        "local": True, "remote": False}

            async def reviewed(op, success=True):
                preview = await request(op)
                assert preview.get("ticket") and not preview["running"]
                result = await finish(await request(op, preview["ticket"]))
                assert result["detail"].startswith("Completed." if success else "Failed."), result
                return result

            def healthy(image):
                item = inspect("app")
                assert item["Image"] == image, item["Image"]
                assert item["State"]["Health"]["Status"] == "healthy"
                assert identity("sentinel") == sentinel, "Unselected service changed"

            row = await service()
            print("Discovered the running service", identity("app"), "built image", first, flush=True)
            second = publish("two")
            assert second != first
            original = inspect("app")
            print("Original service image and active platform", original["Image"],
                  original.get("ImageManifestDescriptor"), flush=True)
            print("Current config files and service hash", row["file"],
                  original["Config"]["Labels"]["com.docker.compose.config-hash"], flush=True)
            print("Resolved updated digest", docker("buildx", "imagetools", "inspect", tag).splitlines()[:3], flush=True)
            print("Runner image inventory",docker("image","ls","--no-trunc","--format","{{.ID}} {{.Repository}}:{{.Tag}}",tag.rsplit(":",1)[0]),flush=True)
            await reviewed(deploy(row))
            healthy(second)
            row = await service()
            assert row["recovery"]
            await reviewed({"action": "rollback", "id": row["id"], "file": row["file"]})
            healthy(first)
            # Re-establish version two, then verify failed health rolls back to it.
            await reviewed(deploy(await service()))
            healthy(second)
            broken = publish("broken", "broken")
            assert broken not in (first, second)
            failed = await reviewed(deploy(await service()), success=False)
            assert "rolled back" in failed["detail"].lower(), failed["detail"]
            healthy(second)

            # A changed trusted file invalidates the original review without recreation.
            row = await service()
            op = deploy(row)
            preview = await request(op)
            assert preview.get("ticket") and not preview["running"]
            before = identity("app")
            compose.write_text(original_file + "\n# changed after review\n")
            try:
                refused = await finish(await request(op, preview["ticket"], allow_error=True))
                assert refused.get("rejected") or refused["detail"].startswith("Failed."), refused
                assert identity("app") == before
                healthy(second)
            finally:
                compose.write_text(original_file)
            print("Compose updated only one service, recovered manually and automatically, and refused a stale file.")
    finally:
        if proc is not None and proc.returncode is None:
            proc.terminate()
            await asyncio.wait_for(proc.wait(), 10)
        # Explicit, unique project/container/image selectors; never prune the daemon.
        try:
            if started_compose:
                docker("compose", "-p", project, "-f", str(compose), "down", "--volumes", "--remove-orphans")
        finally:
            if created_registry:
                docker("rm", "-f", "-v", registry)


if __name__ == "__main__":
    if os.getenv("GITHUB_ACTIONS") != "true" or os.getenv("RUNNER_ENVIRONMENT") != "github-hosted":
        raise SystemExit("Requires a disposable GitHub-hosted runner")
    with tempfile.TemporaryDirectory(prefix="rs-termix-compose-") as directory:
        asyncio.run(exercise(Path(sys.argv[1]).resolve(strict=True), directory))
