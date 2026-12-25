#!/usr/bin/env python3
"""Linux native GUI benchmark, exclusively on an explicitly authorized private X display.

Example (caller must provision an isolated Xwayland/Xvfb display and XAUTHORITY):
  RS_TERMIX_TEST_DISPLAY=:99 DISPLAY=:99 python3 scripts/test-desktop.py \
      ./target/release/rs-termix /tmp/rs-termix-desktop-results --runs 3 --idle 5

Pillow is required. No production profiles, keys, provider tokens or desktop are used.
A meaningful-frame metric uses glyph-contrast probes in TWO rendered content regions;
inspect the saved first/settled screenshots to validate those regions for the layout.
Use --ready-region x,y,w,h twice to calibrate them after the initial screenshot.

--smoke additionally needs a JSON --smoke-plan. Each step supports:
  {"click": [x,y], "wait": 0.15, "expect_ssh": 1, "screenshot": "first"}
Clicks are root-window coordinates on the private display. expect_ssh is the exact
number of connections so far, so an unwanted automatic retry fails the plan.
Provision a plan after reviewing the benchmark screenshot; coordinates are never guessed.
Two saved smoke hosts use different synthetic usernames on ONE loopback fake SSH server.
It reads client identification then disconnects, without authentication or real keys.
The identification must come from the built-in engine, the default for saved hosts.
"""
import argparse
import ctypes as C
import json
import math
import os
from pathlib import Path
import re
import signal
import shutil
import tempfile
import socket
import sqlite3
import subprocess
import threading
import time

from PIL import Image

NOW = time.monotonic


def display_guard():
    display = os.environ.get("DISPLAY", "")
    match = re.fullmatch(r":(\d+)(?:\.\d+)?", display)
    if (not match or int(match[1]) < 90
            or os.environ.get("RS_TERMIX_TEST_DISPLAY") != display):
        raise RuntimeError("Refusing GUI access: DISPLAY must be a local private display >= :90 and RS_TERMIX_TEST_DISPLAY must match it exactly")
    auth = Path(os.environ.get("XAUTHORITY", ""))
    if not auth.is_file():
        raise RuntimeError("Private test display must have an explicit XAUTHORITY file")


class X11:
    def __init__(self):
        display_guard()  # Always check BEFORE opening a display or loading XTest.
        self.x = C.CDLL("libX11.so.6")
        self.xt = None
        p, w, i, u = C.c_void_p, C.c_ulong, C.c_int, C.c_uint
        self.p, self.w = p, w
        self.bind("XOpenDisplay", p, C.c_char_p)
        self.bind("XCloseDisplay", i, p)
        self.bind("XDefaultRootWindow", w, p)
        self.bind("XDisplayWidth", i, p, i)
        self.bind("XDisplayHeight", i, p, i)
        self.bind("XGetImage", p, p, w, i, i, u, u, w, i)
        self.bind("XDestroyImage", i, p)
        self.bind("XSetWindowBackground", i, p, w, w)
        self.bind("XClearWindow", i, p, w)
        self.bind("XSync", i, p, i)
        self.d = self.x.XOpenDisplay(None)
        if not self.d:
            raise RuntimeError("Cannot open the authorized private X display")
        self.root = self.x.XDefaultRootWindow(self.d)
        self.width = self.x.XDisplayWidth(self.d, 0)
        self.height = self.x.XDisplayHeight(self.d, 0)
        if self.width * self.height > 16_000_000:
            raise RuntimeError("Private display surface is too large")

    def bind(self, name, restype, *args):
        f = getattr(self.x, name)
        f.restype, f.argtypes = restype, list(args)

    def clear(self):
        self.x.XSetWindowBackground(self.d, self.root, 0)
        self.x.XClearWindow(self.d, self.root)
        self.x.XSync(self.d, False)

    def read(self):
        class XImage(C.Structure):
            _fields_ = [("width", C.c_int), ("height", C.c_int), ("xoffset", C.c_int),
                        ("format", C.c_int), ("data", C.c_void_p), ("byte_order", C.c_int),
                        ("bitmap_unit", C.c_int), ("bitmap_bit_order", C.c_int),
                        ("bitmap_pad", C.c_int), ("depth", C.c_int),
                        ("bytes_per_line", C.c_int), ("bits_per_pixel", C.c_int),
                        ("red_mask", C.c_ulong), ("green_mask", C.c_ulong), ("blue_mask", C.c_ulong)]
        ptr = self.x.XGetImage(self.d, self.root, 0, 0, self.width, self.height, C.c_ulong(-1), 2)
        if not ptr:
            raise RuntimeError("Cannot capture private X display")
        try:
            a = XImage.from_address(ptr)
            if (a.bits_per_pixel != 32 or a.byte_order != 0
                    or (a.red_mask, a.green_mask, a.blue_mask) != (0xff0000, 0xff00, 0xff)):
                raise RuntimeError("Expected little-endian 32-bit RGB private X display")
            return Image.frombytes("RGB", (self.width, self.height),
                                   C.string_at(a.data, a.bytes_per_line * self.height),
                                   "raw", "BGRX", a.bytes_per_line, 1)
        finally:
            self.x.XDestroyImage(ptr)

    def move(self, xy):
        display_guard()  # Recheck for every input operation.
        x, y = xy
        if not (0 <= x < self.width and 0 <= y < self.height):
            raise ValueError("Pointer is outside the private display")
        if self.xt is None:
            self.xt = C.CDLL("libXtst.so.6")
            self.xt.XTestFakeMotionEvent.argtypes = [C.c_void_p, C.c_int, C.c_int, C.c_int, C.c_ulong]
            self.xt.XTestFakeButtonEvent.argtypes = [C.c_void_p, C.c_uint, C.c_int, C.c_ulong]
            self.xt.XTestFakeMotionEvent.restype = C.c_int
            self.xt.XTestFakeButtonEvent.restype = C.c_int
        self.xt.XTestFakeMotionEvent(self.d, -1, x, y, 0)
        self.x.XSync(self.d, False)

    def click(self, xy):
        self.move(xy)
        self.xt.XTestFakeButtonEvent(self.d, 1, True, 0)
        self.xt.XTestFakeButtonEvent(self.d, 1, False, 0)
        self.x.XSync(self.d, False)

    def close(self):
        self.x.XCloseDisplay(self.d)


def memory(pid):
    result = {}
    for line in Path(f"/proc/{pid}/smaps_rollup").read_text().splitlines():
        key, _, value = line.partition(":")
        if key in {"Rss", "Pss", "Private_Clean", "Private_Dirty", "Swap"}:
            result[key + "_bytes"] = int(value.split()[0]) * 1024
    result["Private_bytes"] = result.get("Private_Clean_bytes", 0) + result.get("Private_Dirty_bytes", 0)
    status = Path(f"/proc/{pid}/status").read_text()
    match = re.search(r"^VmHWM:\s+(\d+) kB$", status, re.M)
    if match:
        result["peak_Rss_bytes"] = int(match[1]) * 1024
    return result


def cpu(pid):
    fields = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
    return (int(fields[11]) + int(fields[12])) / os.sysconf("SC_CLK_TCK")


def system_io_pressure_us():
    """System-wide time with at least one task stalled on IO, when Linux exposes PSI."""
    try:
        summary = Path("/proc/pressure/io").read_text()
    except OSError:
        return None
    match = re.search(r"^some .*\btotal=(\d+)", summary, re.M)
    return int(match[1]) if match else None


def desktop_children(pid):
    return sorted({int(child) for directory in Path(f"/proc/{pid}/task").iterdir()
                   for child in (directory / "children").read_text().split()
                   if child.isdecimal()})


def test_interaction(x, proc, started, timeout, root):
    # The first synthetic host is unpinned and ungrouped. Expanding its
    # actions draws an amber line down the left edge of its row.
    x.click((105, 111))
    while proc.poll() is None and NOW() - started < timeout:
        frame = x.read()
        stripe = frame.crop((40, 98, 46, 160)).convert("RGB")
        if sum(n for n, (r, g, b) in stripe.getcolors(512) if r > 210 and 100 < g < 185 and b < 100) > 60:
            elapsed_ms = round((NOW() - started) * 1000, 2)
            frame.save(root / "host-actions.png")
            x.click((105, 111))
            return elapsed_ms
        time.sleep(.005)
    x.read().save(root / "interaction-timeout.png")
    raise RuntimeError("Saved host actions did not respond on the private test display")


def meaningful(image, regions):
    """Foreground glyph contrast on dark content, in both catalog and dashboard."""
    for x, y, w, h in regions:
        hist = image.crop((x, y, x + w, y + h)).convert("L").histogram()
        if sum(hist[125:]) < 100 or sum(hist[:75]) < 500:
            return False
        if sum(1 for n in hist if n) < 20:
            return False
    return True


def environment(home):
    # Provider/GitHub tokens, SSH agent socket and user config are not inherited.
    keys = ("DISPLAY", "XAUTHORITY", "XDG_RUNTIME_DIR", "PATH", "LANG", "LC_ALL",
            "SLINT_BACKEND", "SLINT_RENDERER", "WINIT_UNIX_BACKEND", "LIBGL_ALWAYS_SOFTWARE")
    env = {k: os.environ[k] for k in keys if k in os.environ}
    for suffix in ("config", "cache", "data"):
        (home / suffix).mkdir(parents=True, exist_ok=True)
    env.update(HOME=str(home), XDG_CONFIG_HOME=str(home / "config"),
               XDG_CACHE_HOME=str(home / "cache"), XDG_DATA_HOME=str(home / "data"),
               MESA_SHADER_CACHE_DIR=str(home / "cache/mesa"), GDK_BACKEND="x11")
    # Force this test to use X11, even when its parent session uses Wayland.
    env["WINIT_UNIX_BACKEND"] = "x11"
    return env


def database(binary, db, env, count, port=None):
    subprocess.run([str(binary), "--db", str(db), "hosts"], env=env,
                   stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, check=True, timeout=15)
    with sqlite3.connect(db) as connection:
        connection.executemany("INSERT INTO hosts (id,name,address,port,username,folder,tags,pinned) VALUES (?,?,?,?,?,?,?,?)", [
            (f"synthetic-{i:04}", f"Synthetic host {i:04}", "127.0.0.1" if port else f"192.0.2.{i % 250 + 1}",
             port if port else 2200 + i, f"synthetic{i:04}", "", '["synthetic"]', 0)
            for i in range(count)])


def stop(proc):
    # A dedicated session includes any SSH child processes opened during smoke.
    try:
        os.killpg(proc.pid, signal.SIGTERM)
    except ProcessLookupError:
        return
    try:
        proc.wait(timeout=3)
    except subprocess.TimeoutExpired:
        os.killpg(proc.pid, signal.SIGKILL)
        proc.wait(timeout=3)


class FakeSSH:
    def __init__(self):
        self.socket = socket.socket()
        self.socket.bind(("127.0.0.1", 0))
        self.socket.listen(4)
        self.socket.settimeout(.15)
        self.port = self.socket.getsockname()[1]
        self.identifications = []
        self.done = threading.Event()
        self.thread = threading.Thread(target=self.run, daemon=True)
        self.thread.start()

    def run(self):
        while not self.done.is_set():
            try:
                connection, _ = self.socket.accept()
            except socket.timeout:
                continue
            except OSError:
                break
            with connection:
                connection.settimeout(3)
                try:
                    connection.sendall(b"SSH-2.0-RSTermixSyntheticTest\r\n")
                    banner = bytearray()
                    while len(banner) < 256 and not banner.endswith(b"\n"):
                        part = connection.recv(1)
                        if not part:
                            break
                        banner.extend(part)
                    # The checks below decide which client this has to be.
                    self.identifications.append(banner.decode("ascii", "replace").strip())
                    # Deliberately close BEFORE key exchange or authentication.
                except OSError:
                    pass

    def close(self):
        self.done.set()
        self.socket.close()
        self.thread.join(timeout=4)


def run(args, x, run_id, root, smoke_plan=None):
    if not args.cold_exe:
        return measure(args, x, run_id, root, args.binary, smoke_plan)
    # Never evict a real application, shared library or system-wide cache.
    # Copy without reflinks, sync the private file and request page eviction.
    with tempfile.TemporaryDirectory(dir=args.binary.parent, prefix="rs-termix-cold-") as tmp:
        copy = Path(tmp) / "rs-termix"
        with args.binary.open("rb") as src, copy.open("xb") as dst:
            shutil.copyfileobj(src, dst)
            dst.flush()
            copy.chmod(0o700)
            os.fsync(dst.fileno())
            os.posix_fadvise(dst.fileno(), 0, 0, os.POSIX_FADV_DONTNEED)
        return measure(args, x, run_id, root, copy, smoke_plan)


def measure(args, x, run_id, root, executable, smoke_plan):
    home = root / "home"
    env = environment(home)
    fake = FakeSSH() if smoke_plan is not None else None
    db = root / "synthetic.sqlite3"
    try:
        database(args.binary, db, env, 2 if fake else args.hosts, fake.port if fake else None)
        x.clear()
        if args.interact or smoke_plan is not None:
            # Start outside the hover rail when the private display is reused.
            x.move((x.width // 2, x.height // 2))
        time.sleep(.1)
        baseline = x.read()
        # The compact sidebar and dashboard both show the first two synthetic
        # hosts here, even in the two-host SSH smoke test. Exclude the headers.
        regions = args.ready_region or [(50, 84, min(248, x.width - 50), min(122, x.height - 84)),
                                         (min(340, x.width // 2), 168, min(440, x.width // 3), min(72, x.height - 168))]
        for rx, ry, rw, rh in regions:
            if min(rx, ry) < 0 or min(rw, rh) < 1 or rx + rw > x.width or ry + rh > x.height:
                raise ValueError("Ready region lies outside private display; supply --ready-region")
        if meaningful(baseline, regions):
            baseline.save(root / "occupied-display.png")
            raise RuntimeError("Private display contains another visible app; use an empty isolated display")
        with (root / "desktop.log").open("wb") as log:
            pressure_before = system_io_pressure_us()
            started = NOW()
            proc = subprocess.Popen([str(executable), "--db", str(db), "desktop"], env=env,
                                    stdout=log, stderr=log, start_new_session=True)
            try:
                peak_pss = 0
                while True:
                    if proc.poll() is not None:
                        raise RuntimeError(f"Desktop exited ({proc.returncode}); inspect {root / 'desktop.log'}")
                    image = x.read()
                    if meaningful(image, regions):
                        first_ms = (NOW() - started) * 1000
                        break
                    if NOW() - started > args.timeout:
                        image.save(root / "render-timeout.png")
                        raise RuntimeError("Meaningful render timed out; inspect screenshot and calibrate ready regions")
                    time.sleep(args.poll)
                pressure_after = system_io_pressure_us()
                pressure_ms = None
                if pressure_before is not None and pressure_after is not None and pressure_after >= pressure_before:
                    pressure_ms = round((pressure_after - pressure_before) / 1000, 3)
                first_cpu_ms = round(cpu(proc.pid) * 1000, 2)
                first_memory = memory(proc.pid)
                interactive_ms = test_interaction(x, proc, started, args.timeout, root) if args.interact else None
                image.save(root / "first-meaningful.png")
                peak_pss = first_memory["Pss_bytes"]
                time.sleep(args.settle)
                idle_start, cpu_start = NOW(), cpu(proc.pid)
                while NOW() - idle_start < args.idle:
                    remaining = max(0, args.idle - (NOW() - idle_start))
                    time.sleep(min(.1, remaining))
                    if proc.poll() is not None:
                        raise RuntimeError("Desktop exited while measuring idle")
                    peak_pss = max(peak_pss, memory(proc.pid)["Pss_bytes"])
                elapsed = NOW() - idle_start
                cpu_elapsed = cpu(proc.pid) - cpu_start
                idle_memory = memory(proc.pid)
                children = desktop_children(proc.pid)
                if children:
                    raise RuntimeError("Unexpected child process in idle desktop benchmark")
                x.read().save(root / "settled.png")
                result = dict(run=run_id, hosts=2 if fake else args.hosts, first_meaningful_frame_ms=round(first_ms, 2),
                              frame_detection="two-region dark-background glyph contrast; verify screenshots",
                              ready_regions=regions, first_frame_memory=first_memory, idle_memory=idle_memory,
                              first_frame_process_cpu_ms=first_cpu_ms, first_frame_system_io_pressure_ms=pressure_ms,
                              sampled_peak_Pss_bytes=peak_pss, idle_seconds=round(elapsed, 3),
                              idle_cpu_percent_one_core=round(cpu_elapsed / elapsed * 100, 4) if elapsed > 0 else None,
                              binary_bytes=executable.stat().st_size, display=os.environ["DISPLAY"],
                              idle_child_count=len(children), host_actions_ms=interactive_ms,
                              private_executable_eviction_requested=args.cold_exe)
                if smoke_plan is not None:
                    for i, step in enumerate(smoke_plan):
                        if "click" in step:
                            x.click(step["click"])
                        time.sleep(float(step.get("wait", .2)))
                        if "expect_ssh" in step:
                            deadline = NOW() + args.timeout
                            while len(fake.identifications) < int(step["expect_ssh"]):
                                if proc.poll() is not None or NOW() > deadline:
                                    x.read().save(root / f"smoke-failed-{i}.png")
                                    raise RuntimeError(f"Smoke step {i} did not produce the expected SSH identification")
                                time.sleep(.02)
                            if len(fake.identifications) != int(step["expect_ssh"]):
                                raise RuntimeError(f"Smoke step {i} opened more SSH connections than expected")
                        if "screenshot" in step:
                            name = str(step["screenshot"])
                            if not re.fullmatch(r"[a-zA-Z0-9_-]{1,80}", name):
                                raise ValueError("Invalid smoke screenshot name")
                            x.read().save(root / f"smoke-{name}.png")
                    # A failed first connection must not have been retried during later steps.
                    if len(fake.identifications) != 2:
                        raise RuntimeError("Smoke must prove exactly two separate SSH connections")
                    if not all(name.startswith("SSH-2.0-russh_") for name in fake.identifications):
                        raise RuntimeError(f"Expected the built-in SSH engine, got {fake.identifications}")
                    result["smoke"] = dict(identifications=fake.identifications, authenticated=False)
                return result
            finally:
                stop(proc)
    finally:
        if fake:
            fake.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("binary", type=Path)
    parser.add_argument("output_dir", type=Path)
    parser.add_argument("--runs", type=int, default=3)
    parser.add_argument("--interact", action="store_true",
                        help="Measure launch through a real synthetic host action click and paint at 1280x800")
    parser.add_argument("--cold-exe", action="store_true",
                        help="Launch a private executable copy after a Linux cache eviction hint. Shared libraries and fonts may be warm.")
    parser.add_argument("--hosts", type=int, default=1000)
    parser.add_argument("--idle", type=float, default=3)
    parser.add_argument("--settle", type=float, default=.7)
    parser.add_argument("--timeout", type=float, default=15)
    parser.add_argument("--poll", type=float, default=.01)
    parser.add_argument("--ready-region", action="append", type=lambda s: tuple(map(int, s.split(","))))
    parser.add_argument("--smoke", action="store_true")
    parser.add_argument("--smoke-plan", type=Path)
    args = parser.parse_args()
    display_guard()
    args.binary = args.binary.resolve(strict=True)
    if not 1 <= args.runs <= 100 or not 1 <= args.hosts <= 10000:
        parser.error("runs must be 1..100; hosts 1..10000")
    if not all(math.isfinite(n) and n >= 0 for n in [args.idle, args.settle, args.timeout, args.poll]) or args.poll < .001 or args.timeout <= 0:
        parser.error("finite nonnegative delays required; timeout > 0 and poll >= .001")
    if args.ready_region and (len(args.ready_region) < 2 or any(len(r) != 4 for r in args.ready_region)):
        parser.error("provide at least two --ready-region x,y,w,h probes")
    if args.smoke and not args.smoke_plan:
        parser.error("--smoke requires a reviewed --smoke-plan coordinate JSON")
    smoke_plan = json.loads(args.smoke_plan.read_text()) if args.smoke else None
    if args.smoke and (not isinstance(smoke_plan, list) or not smoke_plan):
        parser.error("smoke plan must be a nonempty JSON array")
    args.output_dir = args.output_dir.resolve()
    args.output_dir.mkdir(parents=True, exist_ok=True)
    if any(args.output_dir.iterdir()):
        parser.error("output directory must be empty to prevent mixing or overwriting measurements")
    x = X11()
    if args.interact and (x.width, x.height) != (1280, 800):
        parser.error("The reviewed interaction coordinates require a 1280x800 display")
    try:
        for i in range(args.runs):
            root = args.output_dir / f"run-{i:03}"
            root.mkdir()
            result = run(args, x, i, root, smoke_plan)
            line = json.dumps(result)
            print(line, flush=True)
            with (args.output_dir / "results.jsonl").open("a") as out:
                out.write(line + "\n")
    finally:
        x.close()


if __name__ == "__main__":
    main()
