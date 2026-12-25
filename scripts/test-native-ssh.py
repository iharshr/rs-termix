#!/usr/bin/env python3
"""Optional authenticated native Slint integration test on a PRIVATE 1280x800 X display.

Dependencies: asyncssh, aiohttp, Pillow (only in an isolated /tmp test venv).
The caller provisions Xvfb/Xwayland; this script NEVER starts an X server.
  RS_TERMIX_TEST_DISPLAY=$DISPLAY /tmp/rs-termix-native/loopback-venv/bin/python \
    scripts/test-native-ssh.py /absolute/rs-termix /tmp/empty-native-ssh-output

Uses reviewed coordinates from desktop-smoke.json and the compact 1280x800 layout.
--paste-key starts without a known_hosts file. It reads the fingerprint in the
first-use dialog, compares it with the fixture's key and only then trusts it.
No real profiles/keys, production desktop, external SSH, shell execution or daemon.
Native terminal contents are verified through its actual Ctrl+Shift+C action and
an X11 clipboard request, alongside server-side authenticated input assertions.
SFTP listing is verified at the fixture and captured in a screenshot; the native
app offers file download rather than an inline content viewer.
"""
import argparse
import asyncio
import ctypes as C
import importlib.util
import json
import os
from pathlib import Path
import socket
import sqlite3
import subprocess
import tempfile

import asyncssh
from PIL import Image, ImageDraw, ImageFont

HERE = Path(__file__).resolve().parent


def load(name, filename):
    spec = importlib.util.spec_from_file_location(name, HERE / filename)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


GUI = load("rs_termix_desktop_test", "test-desktop.py")
LOOP = load("rs_termix_loopback_test", "test-loopback.py")


class Input:
    def __init__(self, x):
        self.x = x
        self.p = C.c_void_p
        self.w = C.c_ulong
        x.bind("XKeysymToKeycode", C.c_uint, self.p, self.w)
        x.bind("XQueryPointer", C.c_int, self.p, self.w, C.POINTER(self.w), C.POINTER(self.w),
               *[C.POINTER(C.c_int)] * 4, C.POINTER(C.c_uint))
        x.bind("XSetInputFocus", C.c_int, self.p, self.w, C.c_int, self.w)
        x.bind("XInternAtom", self.w, self.p, C.c_char_p, C.c_int)
        x.bind("XCreateSimpleWindow", self.w, self.p, self.w, C.c_int, C.c_int,
               C.c_uint, C.c_uint, C.c_uint, self.w, self.w)
        x.bind("XDestroyWindow", C.c_int, self.p, self.w)
        x.bind("XConvertSelection", C.c_int, self.p, self.w, self.w, self.w, self.w, self.w)
        x.bind("XGetWindowProperty", C.c_int, self.p, self.w, self.w, C.c_long, C.c_long,
               C.c_int, self.w, C.POINTER(self.w), C.POINTER(C.c_int),
               C.POINTER(self.w), C.POINTER(self.w), C.POINTER(self.p))
        x.bind("XFree", C.c_int, self.p)
        self.requestor = x.x.XCreateSimpleWindow(x.d, x.root, 0, 0, 1, 1, 0, 0, 0)

    async def focus(self, xy):
        self.x.click(xy)
        root, child = self.w(), self.w()
        coords = [C.c_int() for _ in range(4)]
        mask = C.c_uint()
        if not self.x.x.XQueryPointer(self.x.d, self.x.root, C.byref(root), C.byref(child),
                                     *[C.byref(c) for c in coords], C.byref(mask)) or not child.value:
            raise AssertionError("No private app window under terminal focus coordinate")
        self.x.x.XSetInputFocus(self.x.d, child, 2, 0)
        self.x.x.XSync(self.x.d, False)
        await asyncio.sleep(.08)

    def key(self, keysym, modifiers=()):
        GUI.display_guard()
        xt = self.x.xt  # Initialized by focus/click.
        xt.XTestFakeKeyEvent.argtypes = [self.p, C.c_uint, C.c_int, self.w]
        xt.XTestFakeKeyEvent.restype = C.c_int
        def event(sym, pressed):
            code = self.x.x.XKeysymToKeycode(self.x.d, sym)
            if not code:
                raise RuntimeError(f"Private display lacks test keysym {sym}")
            xt.XTestFakeKeyEvent(self.x.d, code, pressed, 0)
        try:
            for sym in modifiers:
                event(sym, True)
            event(keysym, True)
            event(keysym, False)
        finally:
            for sym in reversed(modifiers):
                event(sym, False)
            self.x.x.XSync(self.x.d, False)

    async def shift_click(self, point):
        GUI.display_guard()
        xt = self.x.xt
        xt.XTestFakeKeyEvent.argtypes = [self.p, C.c_uint, C.c_int, self.w]
        shift = self.x.x.XKeysymToKeycode(self.x.d, 0xffe1)
        xt.XTestFakeKeyEvent(self.x.d, shift, True, 0)
        self.x.x.XSync(self.x.d, False)
        try:
            await asyncio.sleep(.1)
            self.x.click(point)
            await asyncio.sleep(.15)
        finally:
            xt.XTestFakeKeyEvent(self.x.d, shift, False, 0)
            self.x.x.XSync(self.x.d, False)

    async def text(self, text):
        for ch in text:
            assert ch.isascii() and ch.islower() or ch.isdigit()
            self.key(ord(ch))
            await asyncio.sleep(.015)

    async def clipboard(self):
        atom = lambda name: self.x.x.XInternAtom(self.x.d, name, False)
        selection, target, prop = atom(b"CLIPBOARD"), atom(b"UTF8_STRING"), atom(b"RS_TERMIX_SYNTHETIC_TEST")
        self.x.x.XConvertSelection(self.x.d, selection, target, prop, self.requestor, 0)
        self.x.x.XSync(self.x.d, False)
        async with asyncio.timeout(4):
            while True:
                kind, fmt, count, remaining, data = self.w(), C.c_int(), self.w(), self.w(), self.p()
                rc = self.x.x.XGetWindowProperty(self.x.d, self.requestor, prop, 0, 65536,
                                                True, target, C.byref(kind), C.byref(fmt),
                                                C.byref(count), C.byref(remaining), C.byref(data))
                try:
                    if rc == 0 and kind.value:
                        assert fmt.value == 8 and remaining.value == 0
                        return C.string_at(data, count.value).decode("utf-8")
                finally:
                    if data:
                        self.x.x.XFree(data)
                await asyncio.sleep(.02)

    def close(self):
        self.x.x.XDestroyWindow(self.x.d, self.requestor)


async def until(predicate, proc, timeout=15):
    async with asyncio.timeout(timeout):
        while not predicate():
            if proc.poll() is not None:
                raise RuntimeError("Native app exited; inspect native.log")
            await asyncio.sleep(.025)


async def verify_sidebar(x, proc, output):
    # Compare background strips below the single host on our private 1280x800
    # display. This distinguishes an overlay from a docked panel without OCR.
    def strips():
        frame = x.read()
        return tuple(frame.getpixel((column, 533)) for column in (8, 110, 260, 385))

    rail, hosts, _, workspace = strips()
    assert len({rail, hosts, workspace}) == 3

    async def check(point, expected, click=False):
        (x.click if click else x.move)(point)
        await until(lambda: strips() == expected, proc, timeout=5)

    full = (rail, hosts, hosts, workspace)
    collapsed = (rail, workspace, workspace, workspace)
    wide = (rail, rail, hosts, hosts)
    await check((18, 80), (rail, rail, hosts, workspace))
    await check((860, 74), full)
    await check((270, 26), collapsed, click=True)
    await check((18, 70), wide)
    x.move((315, 160))
    await asyncio.sleep(.25)
    assert strips() == wide
    x.read().save(output / "sidebar-preview.png")
    await check((750, 200), collapsed)
    await check((60, 20), full, click=True)
    await check((20, 754), wide, click=True)
    x.move((750, 200))
    await asyncio.sleep(.25)
    assert strips() == wide
    await check((20, 754), full, click=True)
    await check((750, 200), full)


async def verify_page_hints(x, proc, inputs, output):
    # Compare the rendered status text with this run's initial footer, without
    # depending on the particular font or antialiasing on the test machine.
    def footer():
        return x.read().crop((340, 778, 900, 798)).tobytes()

    initial = footer()
    x.click((1220, 186))  # First host's Scripts shortcut
    await until(lambda: footer() != initial, proc, timeout=5)
    await inputs.focus((1080, 19))  # Header AI
    x.move((750, 200))
    await until(lambda: x.read().getpixel((900, 350)) == (54, 55, 50), proc, timeout=5)
    x.read().save(output / "scripts-assistant.png")
    x.click((1154, 19))  # Account, no GitHub request. Assistant stays open.
    await asyncio.sleep(.25)
    x.read().save(output / "account-assistant.png")
    x.click((1080, 19))
    await until(lambda: footer() == initial, proc, timeout=5)
    await inputs.shift_click((462, 19))  # Scripts
    divider = (52, 57, 44)
    await until(lambda: x.read().getpixel((805, 340)) == divider, proc, timeout=5)
    x.read().save(output / "tool-split.png")
    x.click((1260, 19))  # Stack tools
    await until(lambda: x.read().getpixel((650, 407)) == divider, proc, timeout=5)
    x.click((1260, 19))
    await until(lambda: x.read().getpixel((805, 340)) == divider, proc, timeout=5)
    x.click((1226, 19))  # Exit split
    await until(lambda: x.read().getpixel((805, 340)) != divider, proc, timeout=5)
    x.read().save(output / "account-header.png")
    x.click((389, 19))  # Return to the dashboard before connecting.
    await asyncio.sleep(.25)


FINGERPRINT = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/:"


def read_fingerprint(frame, left, middle, length=50):
    """Read one line of the app's 12 px JetBrains Mono by comparing each cell with
    every character that a SHA256 fingerprint can contain."""
    scale, advance, top = 16, 7.2, middle - 8
    path = HERE.parent / "crates/runtime/fonts/JetBrainsMono-Regular.ttf"
    font = ImageFont.truetype(str(path), 12 * scale)
    gray = frame.convert("L")
    background = gray.getpixel((left - 4, middle))
    peak = max(gray.crop((left, top, left + 360, top + 16)).tobytes())
    if peak - background < 60:
        raise AssertionError("No readable fingerprint in the dialog")
    glyphs = {}

    def glyph(char, offset):
        if (char, offset) not in glyphs:
            cell = Image.new("L", (9 * scale, 16 * scale), 0)
            ImageDraw.Draw(cell).text(((offset + 1) * scale, 12 * scale), char,
                                      font=font, fill=255, anchor="ls")
            glyphs[char, offset] = cell.resize((9, 16), Image.Resampling.BOX).tobytes()
        return glyphs[char, offset]

    text = ""
    for index in range(length):
        x = left + advance * index
        column, offset = int(x), round((x - int(x)) * 5) / 5
        cell = [max(0, (value - background) * 255 / (peak - background))
                for value in gray.crop((column - 1, top, column + 8, top + 16)).tobytes()]
        text += min(FINGERPRINT, key=lambda char: sum(
            (a - b) ** 2 for a, b in zip(cell, glyph(char, offset))))
    return text


# The host-key question at 1280x800, with Cancel focused.
TRUST_BOX = (376, 278, 903, 521)
TRUST_ACCEPT = (825, 491)


def trust_dialog(x, hint=False):
    """Whether the question is open, by its border and its primary button, and
    whether the hint about dropped keys stands beside its buttons."""
    frame = x.read()
    left, top, right, bottom = TRUST_BOX
    hinted = sum(count for count, color in frame.crop((392, 476, 680, 506)).getcolors(9000)
                 if color[0] > 150) > 100
    return (all(frame.getpixel(point) == (148, 100, 49)
                for point in [(640, top), (640, bottom), (left, 400), (right, 400)])
            and frame.getpixel((766, 491)) == (245, 145, 69) and hinted == hint)


async def trust_first_use(inputs, proc, db, server, counts, output):
    """Answer the first-use question like a careful user."""
    x = inputs.x

    def stored():
        with sqlite3.connect(db) as conn:
            return conn.execute("SELECT count(*) FROM local_host_keys").fetchone()[0]

    await until(lambda: trust_dialog(x), proc, 8)
    # A Return meant for whatever was open before must not answer the question.
    # The hint about the dropped key moves nothing in the dialog.
    inputs.key(0xff0d)
    await until(lambda: trust_dialog(x, hint=True), proc, 4)
    x.read().save(output / "trust-early-key.png")
    # The next key after a pause removes the notice. Shift does nothing else.
    await asyncio.sleep(.6)
    inputs.key(0xffe1)
    await until(lambda: trust_dialog(x), proc, 4)
    frame = x.read()
    frame.save(output / "trust.png")
    assert frame.getpixel((720, 476)) == (255, 180, 120), "Cancel is not focused"
    # Only the focused, safe choice answers to Return.
    inputs.key(0xff0d)
    await until(lambda: not trust_dialog(x), proc, 4)
    await asyncio.sleep(.4)
    x.read().save(output / "trust-cancelled.png")
    assert counts["shells"] == counts["key_validations"] == stored() == 0
    x.click((1249, 85))  # Retry
    await until(lambda: trust_dialog(x), proc, 8)
    await asyncio.sleep(.6)
    shown = read_fingerprint(x.read(), 401, 427)
    expected = server.get_fingerprint()
    assert shown == expected, f"The dialog shows {shown}, the server has {expected}"
    x.click(TRUST_ACCEPT)
    await until(lambda: counts["shells"] == 1 and stored() == 1, proc, 8)
    await asyncio.sleep(.4)
    x.read().save(output / "trusted.png")


async def add_local_key(inputs, proc, db, client, port, output):
    GUI.display_guard()
    x = inputs.x
    x.click((306, 19))
    await asyncio.sleep(.4)
    x.read().save(output / "new-host.png")
    await inputs.focus((506, 159))
    for ch in "127.0.0.1":
        inputs.key(ord(ch))
        await asyncio.sleep(.02)
    await inputs.focus((506, 217))
    await inputs.text("synthetic")
    await inputs.focus((835, 217))
    inputs.key(ord("a"), (0xffe3,))
    await inputs.text(str(port))
    x.click((462, 281))  # Authentication: Private key
    await asyncio.sleep(.3)
    await paste_identity(x, client, (433, 359))
    x.read().save(output / "new-host-key.png")
    x.click((828, 699))  # Save & Connect
    with sqlite3.connect(db) as conn:
        def saved():
            return conn.execute("SELECT name,address,port,username FROM hosts").fetchall()
        await until(saved, proc, timeout=6)
        assert saved() == [("127.0.0.1", "127.0.0.1", port, "synthetic")]
        assert conn.execute("SELECT count(*) FROM local_ssh_keys").fetchone() == (1,)


async def paste_identity(x, client, button):
    # Tk owns a synthetic clipboard only on our private, disposable X server.
    import tkinter
    GUI.display_guard()
    clipboard = tkinter.Tk()
    try:
        clipboard.withdraw()
        clipboard.clipboard_clear()
        clipboard.clipboard_append(client.export_private_key("openssh").decode())
        clipboard.update()
        x.click(button)
        for _ in range(40):
            clipboard.update()
            await asyncio.sleep(.01)
    finally:
        clipboard.destroy()


async def verify_repair(inputs, proc, db, client, counts, output, plan):
    x = inputs.x
    await inputs.focus(plan[0]["click"])
    await asyncio.sleep(1.4)
    x.read().save(output / "rejection.png")
    assert counts["shells"] == 0
    x.click((1176, 85))  # Edit host in the banner of the failed pane
    await asyncio.sleep(.4)
    x.read().save(output / "key-editor.png")
    with sqlite3.connect(db) as conn:
        def sealed():
            return conn.execute("SELECT ciphertext FROM local_ssh_keys").fetchone()
        rejected = sealed()
        await paste_identity(x, client, (433, 344))
        x.read().save(output / "key-staged.png")
        assert sealed() == rejected
        x.click((737, 699))  # Save, without connecting
        await until(lambda: sealed() != rejected, proc, 5)
    await asyncio.sleep(.3)
    assert counts["shells"] == 0
    x.click((1249, 85))  # Retry the same endpoint with its updated key
    await until(lambda: counts["shells"] == 1, proc, 6)
    await asyncio.sleep(.3)
    x.read().save(output / "repaired.png")
    print("Imported key rejection, Edit SSH key, safe save and explicit Retry passed.")


async def verify_workspace(inputs, proc, db, output, streams, counts, plan, restart):
    """Four PTYs, safe manual/startup restore and independent tool pairs."""
    x = inputs.x
    header = [462, 600, 740, 875]
    async def click(xy):
        x.click(xy)
        await asyncio.sleep(.35)

    async def grid(y=407):
        await inputs.focus((header[0], 18))
        for x_pos in header[1:]:
            await inputs.shift_click((x_pos, 18))
        await asyncio.sleep(.35)
        x.read().save(output / "grid.png")
        await until(lambda: all(x.read().getpixel(pt) == (52, 57, 44)
                                for pt in [(805, 170), (805, 550), (510, y), (1050, y)]), proc)

    async def save(name):
        await click((1015, 18))
        await inputs.focus((925, 150))
        await inputs.text(name)
        await click((1210, 150))
        with sqlite3.connect(db) as connection:
            def layout():
                return connection.execute("SELECT layout FROM local_layouts WHERE name=?", (name,)).fetchone()
            await until(layout, proc, 5)
            return json.loads(layout()[0])

    def startup():
        with sqlite3.connect(db) as connection:
            enabled, raw = connection.execute(
                "SELECT restore,last_workspace FROM layout_state WHERE id=1"
            ).fetchone() or (0, None)
        return bool(enabled), json.loads(raw) if raw else None

    for index in range(4):
        await click((375, 18))
        await click(plan[0]["click"])
        await until(lambda: len(streams) == index + 1, proc)
    await grid(388)
    for index, point in enumerate([(450, 180), (950, 180), (450, 555), (950, 555)]):
        await inputs.focus(point)
        marker = f"focus{index}"
        await inputs.text(marker)
        await until(lambda: marker.encode() in streams[index], proc, 5)
    assert [bytes(s) for s in streams] == [f"focus{i}".encode() for i in range(4)]
    x.read().save(output / "four-ssh.png")
    x.move((875, 18))
    x.xt.XTestFakeButtonEvent(x.d, 1, True, 0)
    for pos in (850, 735, 570, 462):
        x.move((pos, 18))
        await asyncio.sleep(.1)
    x.xt.XTestFakeButtonEvent(x.d, 1, False, 0)
    x.x.XSync(x.d, False)
    await asyncio.sleep(.2)
    await click((1080, 18))
    await inputs.focus((1010, 664))
    await inputs.text("localdraft")
    layout = await save("servers")
    assert layout["assistant"] and layout["visible"] == [2, 3, 4, 1], layout
    assert "localdraft" not in json.dumps(layout)
    assert all("terminal" in t for t in layout["tabs"][1:])
    proc = await restart()
    await click((1015, 18))
    x.read().save(output / "restore-picker.png")
    assert startup() == (False, None)
    await click((815, 291))  # Enable while the workspace still contains only Dashboard.
    await until(lambda: startup()[0], proc, 5)
    assert startup()[1]["tabs"] == ["dashboard"]
    await click((1123, 230))
    await asyncio.sleep(.3)
    x.read().save(output / "restored-ssh.png")
    assert counts["shells"] == 4 and counts["listings"] == 0
    await until(lambda: x.read().getpixel((900, 350)) == (54, 55, 50), proc, 4)
    await click((1080, 18))
    await until(lambda: x.read().getpixel((805, 170)) == (52, 57, 44), proc, 4)

    # Capture the workspace on quit, including changes made after opting in.
    proc = await restart()
    assert startup() == (True, {**layout, "assistant": False}), startup()
    await until(lambda: all(x.read().getpixel(pt) == (52, 57, 44)
                            for pt in [(805, 170), (805, 550), (510, 388), (1050, 388)]), proc, 5)
    x.read().save(output / "startup-ssh.png")
    assert counts["shells"] == 4 and counts["listings"] == 0
    await click((1015, 18))
    await click((815, 291))
    await until(lambda: startup() == (False, None), proc, 5)
    await click((1241, 71))
    await click((565, 227))  # Connect just the upper-left restored terminal.
    await until(lambda: counts["shells"] == 5, proc, 6)

    # Start clean, keeping the stored layout. The second host never connects.
    proc = await restart()
    assert startup() == (False, None)
    assert x.read().getpixel((805, 170)) != (52, 57, 44)
    for y, draft in [(186, "east"), (221, "west")]:
        await click((375, 18))
        await click((1220, y))
        await click((1205, 68))
        await inputs.focus((715, 156))
        await inputs.text(draft)
        await click((375, 18))
        await click((1189, y))
    for pos, draft in [(462, "east"), (740, "west")]:
        await click((pos, 18))
        await inputs.focus((715, 156))
        inputs.key(ord("a"), (0xffe3,))
        inputs.key(ord("c"), (0xffe3,))
        await asyncio.sleep(.2)
        assert await inputs.clipboard() == draft
    await grid()
    x.read().save(output / "four-tools.png")
    layout = await save("tools")
    assert layout["visible"] == [1, 2, 3, 4]
    _, a, b, c, d = layout["tabs"]
    assert a["scripts"] == b["files"] and c["scripts"] == d["files"] and a != c
    assert all(word not in json.dumps(layout) for word in ("east", "west"))
    assert counts["shells"] == 5 and counts["listings"] == 0
    await click((815, 329))  # The list now contains two saved layouts.
    await until(lambda: startup()[0], proc, 5)
    x.read().save(output / "layouts.png")
    proc = await restart()
    assert startup() == (True, layout)
    x.read().save(output / "startup-tools.png")
    await until(lambda: all(x.read().getpixel(pt) == (52, 57, 44)
                            for pt in [(805, 170), (805, 550), (510, 407), (1050, 407)]), proc, 5)
    assert counts["shells"] == 5 and counts["listings"] == 0
    print("Four SSH streams, tab drag, offline manual restore, startup opt-in, explicit reconnect, opt-out and per-host tools passed.")


async def verify(binary, output, x, paste_key, workspace, repair):
    # All cryptographic keys and profile state disappear after this context exits.
    with tempfile.TemporaryDirectory(prefix="rs-termix-native-auth-") as tmp:
        root = Path(tmp)
        home, remote = root / "home", root / "remote"
        home.mkdir(); remote.mkdir()
        directory = "Project's café"
        (remote / directory).mkdir()
        (remote / directory / "native-sftp-proof.txt").write_text("Synthetic encrypted SFTP fixture\n")
        client, server = asyncssh.generate_private_key("ssh-ed25519"), asyncssh.generate_private_key("ssh-ed25519")
        identity, trust = root / "identity", root / "known_hosts"
        identity.write_bytes(client.export_private_key("openssh")); identity.chmod(0o600)
        counts = {"key_validations": 0, "shells": 0, "listings": 0}
        streams = []
        commands = []

        async def echo(process):
            index, stream = len(streams), bytearray()
            commands.append(process.command)
            streams.append(stream)
            counts["shells"] += 1
            process.stdout.write(f"nativefixture{index}ready\r\n".encode() + b"\x1b[?1h")
            try:
                while True:
                    try:
                        data = await process.stdin.read(4096)
                    except asyncssh.TerminalSizeChanged:
                        continue  # Native pane layout forwards authenticated PTY resize.
                    if not data:
                        break
                    stream.extend(data)
                    if len(stream) > 65536:
                        break
                    # Echo ordinary input continuously so native screen text can
                    # be verified regardless of transport chunk boundaries. Do
                    # not replay terminal control keys as display instructions.
                    if all(32 <= byte < 127 or byte in (10,13) for byte in data):
                        process.stdout.write(data.replace(b"\r", b"\r\n"))
            except (asyncssh.Error, OSError):
                pass
            finally:
                process.exit(0)

        class SFTP(asyncssh.SFTPServer):
            async def scandir(self, path):
                counts["listings"] += 1
                async for entry in super().scandir(path):
                    yield entry

        listener = await asyncssh.create_server(
            lambda: LOOP.Fixture(client.convert_to_public(), counts), "127.0.0.1", 0,
            server_host_keys=[server], encoding=None, line_editor=False,
            process_factory=echo, sftp_factory=lambda channel: SFTP(channel, chroot=str(remote)),
            allow_scp=False, login_timeout=10)
        port = listener.get_port()
        trust.write_bytes(f"[127.0.0.1]:{port} ".encode() + server.export_public_key("openssh"))
        trust.chmod(0o600)
        env = GUI.environment(home)
        db = root / "synthetic.sqlite3"
        GUI.database(binary, db, env, 0 if paste_key or repair else 1, port)
        with sqlite3.connect(db) as connection:
            # Match the generated catalog ID format required by tunnel definitions.
            connection.execute("UPDATE hosts SET username='synthetic', id='67f86a2c-79be-4db3-a5e8-83b156030030'")
            if workspace:
                connection.execute("INSERT INTO hosts (id,name,address,port,username,folder,tags,pinned) VALUES (?,?,?,?,?,?,?,?)",
                                    ("synthetic-second","Synthetic host 0001","127.0.0.1",port,"second","","[]",0))
        if repair:
            # Import a synthetic but unauthorized identity. Use only that key
            # for the rejected attempt, never a local default key or agent.
            rejected = asyncssh.generate_private_key("ssh-ed25519")
            export = root / "export.json"
            export.write_text(json.dumps({"hosts": [{"ip":"127.0.0.1", "port":port,
                               "username":"synthetic","key":rejected.export_private_key().decode()}]}))
            result = subprocess.run([str(binary), "--db", str(db), "import", str(export), "--include-keys",
                                     "--apply"], env=env, capture_output=True, check=True, timeout=10)
            assert json.loads(result.stdout)["keys_new"] == 1
        plan = json.loads((HERE / "desktop-smoke.json").read_text())
        proc = None
        inputs = None
        try:
            x.clear()
            # An earlier smoke test may have left the pointer over the rail.
            x.move((x.width // 2, x.height // 2))
            with (output / "native.log").open("wb") as log:
                key_flags = [] if paste_key or repair else ["--identity-file", str(identity)]
                # The pasted key starts like a new user, with nothing trusted yet.
                trust_flags = [] if paste_key else ["--known-hosts", str(trust)]
                proc = subprocess.Popen([str(binary), "--db", str(db), *key_flags,
                                         *trust_flags, "desktop"], env=env,
                                        stdout=log, stderr=log, start_new_session=True)
                await until(lambda: GUI.meaningful(x.read(), [(40,0,290,180),(400,45,520,350)]), proc)
                await asyncio.sleep(.6)
                inputs = Input(x)
                if repair:
                    return await verify_repair(inputs, proc, db, client, counts, output, plan)
                if workspace:
                    async def restart():
                        nonlocal proc
                        GUI.stop(proc)
                        x.clear()
                        proc = subprocess.Popen([str(binary), "--db", str(db), *key_flags,
                                                 "--known-hosts", str(trust), "desktop"], env=env,
                                                stdout=log, stderr=log, start_new_session=True)
                        await until(lambda: GUI.meaningful(x.read(), [(40,0,290,180),(400,45,520,350)]), proc)
                        await asyncio.sleep(.6)
                        return proc
                    return await verify_workspace(inputs, proc, db, output, streams, counts, plan, restart)
                if paste_key:
                    await add_local_key(inputs, proc, db, client, port, output)
                    await trust_first_use(inputs, proc, db, server, counts, output)
                    # Restart against the saved profile. No identity argument or clipboard
                    # remains, and the accepted host key must still be trusted.
                    GUI.stop(proc)
                    x.clear()
                    counts.update(shells=0, key_validations=0)
                    streams.clear()
                    commands.clear()
                    x.move((x.width // 2, x.height // 2))
                    proc = subprocess.Popen([str(binary), "--db", str(db), "desktop"], env=env, stdout=log,
                                            stderr=log, start_new_session=True)
                    await until(lambda: GUI.meaningful(x.read(), [(50,90,260,75),(400,130,420,350)]), proc)
                    await asyncio.sleep(.6)
                x.read().save(output / "dashboard.png")
                await verify_sidebar(x, proc, output)
                await verify_page_hints(x, proc, inputs, output)
                assert counts["shells"] == 0
                # Reviewed first-host connect and split controls from the existing plan.
                x.click(plan[0]["click"])
                await until(lambda: counts["shells"] == 1, proc)
                await asyncio.sleep(.3)
                x.click(plan[1]["click"])
                await until(lambda: counts["shells"] == 2, proc)
                await asyncio.sleep(.3)
                for index, xy in enumerate(((500,200),(1000,200))):
                    await inputs.focus(xy)
                    marker = f"nativepane{index}proof"
                    await inputs.text(marker)
                    inputs.key(0xff0d)  # Return
                    await until(lambda: marker.encode() in streams[index] and b"\r" in streams[index], proc)
                    # Verify actual app keyboard encoding at the authenticated remote side.
                    inputs.key(0xff52)  # Up, application cursor mode enabled by fixture.
                    inputs.key(ord('l'), (0xffe3,))  # Ctrl+L
                    inputs.key(ord('x'), (0xffe9,))  # Alt+X
                    await until(lambda: b"\x1bOA" in streams[index] and b"\x0c" in streams[index]
                                and b"\x1bx" in streams[index], proc)
                    # Ctrl+Shift+C copies THAT pane's parsed terminal screen to X11.
                    # Poll until the marker has passed through remote echo + native VT rendering.
                    async with asyncio.timeout(8):
                        while True:
                            inputs.key(ord('c'), (0xffe3,0xffe1))
                            await asyncio.sleep(.1)
                            rendered = await inputs.clipboard()
                            if marker in rendered and f"nativefixture{index}ready" in rendered:
                                break
                            await asyncio.sleep(.05)
                    (output / f"pane-{index}.txt").write_text(rendered)
                x.read().save(output / "authenticated-split.png")
                # Dock Assistant beside both PTYs. Neither session should change.
                x.click((1080, 19))
                await until(lambda: x.read().getpixel((805, 340)) != (52, 57, 44), proc)
                await inputs.focus((430, 200))
                await inputs.text("mixed")
                await until(lambda: b"mixed" in streams[0], proc)
                inputs.key(ord("c"), (0xffe3, 0xffe1))
                await asyncio.sleep(.25)
                assert "nativepane0proof" in await inputs.clipboard()
                assert counts["shells"] == 2 and b"mixed" not in streams[1]
                x.read().save(output / "assistant-ssh.png")
                x.click((1080, 19))
                await until(lambda: x.read().getpixel((805, 340)) == (52, 57, 44), proc)
                # File rail opens the selected authenticated saved host through shared SFTP.
                x.click(next(step["click"] for step in plan if step.get("screenshot") == "files"))
                await asyncio.sleep(.25)
                x.click((1224,69))  # Explicit Refresh after reviewing host/path/transport.
                await until(lambda: counts["listings"] > 0, proc)
                await asyncio.sleep(.5)
                x.read().save(output / "authenticated-sftp-list.png")
                assert commands == [None, None]
                x.click((520, 190))  # Only directory in the synthetic root.
                await until(lambda: counts["listings"] >= 2, proc)
                await asyncio.sleep(.4)
                with sqlite3.connect(db) as check:
                    def bookmarks():
                        return [r[0] for r in check.execute("SELECT path FROM directory_bookmarks")]

                    assert bookmarks() == []
                    x.click((391, 146))  # Save folder
                    await until(lambda: bookmarks() == ["./" + directory], proc)
                    await asyncio.sleep(.4)
                    x.read().save(output / "saved-folder.png")
                    # Create a script through the native editor using the saved directory.
                    x.click((1230,146))  # Open Scripts from the SFTP folder
                    await asyncio.sleep(.35)
                    x.click((1205,68))  # New script
                    await asyncio.sleep(.25)
                    await inputs.focus((725,156))
                    await inputs.text("location")
                    await inputs.focus((695,260))
                    await inputs.text("pwd")
                    # New script inherits the folder from Files. Opening it must not run anything.
                    await asyncio.sleep(.25)
                    x.read().save(output / "new-script.png")
                    x.click((614,551))  # Save
                    def saved_scripts():
                        return list(check.execute("SELECT name,command,directory FROM host_scripts"))
                    await until(lambda: len(saved_scripts()) == 1, proc)
                    assert saved_scripts() == [("location", "pwd", "./" + directory)]
                    await asyncio.sleep(.4)
                    x.click((448,156))
                    await asyncio.sleep(.3)
                    x.read().save(output / "review-script.png")
                    x.click((699,429))  # Cancel preview
                    await asyncio.sleep(.25)
                    x.click((610,429))  # The former Run button must now be absent
                    await asyncio.sleep(.15)
                    assert counts["shells"] == 2
                    x.click((448,156))
                    await asyncio.sleep(.25)
                    x.click((610,429))  # Run once
                    await until(lambda: counts["shells"] == 3, proc)
                    literal = ("./" + directory).replace("'", "'\\''")
                    LOOP.verify_script_command(commands[-1], f"CDPATH= cd -P '{literal}' || exit 1\npwd")
                    assert not streams[-1]  # Never send script bytes as keyboard input
                    x.click((20,135))
                    await asyncio.sleep(.4)
                    x.click((385, 106))  # Go to the parent
                    await until(lambda: counts["listings"] >= 3, proc)
                    await asyncio.sleep(.4)
                    x.click((1107, 191))  # Reopen bookmark in Files
                    await until(lambda: counts["listings"] >= 4, proc)
                    await asyncio.sleep(.4)
                    x.click((1130, 146))  # Terminal here, using the reopened path
                    await until(lambda: counts["shells"] == 4, proc)
                    LOOP.verify_directory_command(commands[-1], "./" + directory)
                    x.click((20, 135))
                    await asyncio.sleep(.4)
                    x.click((1177, 191))  # Open another shell directly from the saved row
                    await until(lambda: counts["shells"] == 5, proc)
                    LOOP.verify_directory_command(commands[-1], "./" + directory)
                    x.click((20, 135))
                    await asyncio.sleep(.4)
                    x.click((1242, 191))  # Remove only the bookmark
                    await until(lambda: bookmarks() == [], proc)
                    assert (remote / directory / "native-sftp-proof.txt").is_file()

                    # Exercise the network editor without starting a real VPN. This SSH
                    # fixture denies every forwarding request to external destinations.
                    x.click((20,286))  # Network
                    await asyncio.sleep(.4)
                    x.click((1191,69))  # New profile
                    await asyncio.sleep(.35)
                    with socket.socket() as probe:
                        probe.bind(("127.0.0.1",0))
                        local_port = probe.getsockname()[1]

                    def local_busy():
                        with socket.socket() as probe:
                            try:
                                probe.bind(("127.0.0.1",local_port))
                                return False
                            except OSError:
                                return True

                    def profiles():
                        return [json.loads(spec) for spec, in check.execute("SELECT spec FROM network_profiles ORDER BY name")]

                    await inputs.focus((431,186))
                    await inputs.text("work")
                    await inputs.focus((1194,226))
                    inputs.key(ord("a"),(0xffe3,))
                    await inputs.text(str(local_port))
                    await inputs.focus((444,266))
                    await inputs.text("localhost")
                    x.click((1191,306))  # Save
                    await until(lambda: len(profiles()) == 1, proc)
                    assert profiles()[0]["listenPort"] == local_port
                    await asyncio.sleep(.45)
                    x.click((1086,193))  # Review
                    await asyncio.sleep(.35)
                    x.read().save(output / "network-review.png")
                    assert not local_busy()
                    x.click((1072,307))  # Cancel
                    await asyncio.sleep(.25)
                    assert not local_busy()
                    x.click((1086,193))
                    await asyncio.sleep(.25)
                    x.click((1185,307))  # Approve
                    await until(local_busy,proc)
                    await asyncio.sleep(2.25)
                    x.read().save(output / "network-active.png")
                    x.click((1195,193))  # Stop
                    await until(lambda: not local_busy(),proc)
                    await asyncio.sleep(.45)
                    x.click((1111,69))  # + VPN defaults to GlobalProtect
                    await asyncio.sleep(.3)
                    await inputs.focus((431,186))
                    await inputs.text("vpn")
                    inputs.key(ord("."))
                    await inputs.text("invalid")
                    await inputs.focus((440,225))
                    await inputs.text("fixture")
                    await inputs.focus((440,266))
                    await inputs.text("office")
                    x.read().save(output / "network-vpn.png")
                    plugin = any(Path(directory, "nm-openconnect-service").is_file() for directory in (
                        "/usr/libexec", "/usr/lib/NetworkManager", "/usr/lib", "/usr/lib64/NetworkManager"))
                    cli = any(Path(directory, "openconnect").is_file() for directory in ("/usr/bin", "/usr/sbin"))
                    if plugin and cli and Path("/usr/bin/nmcli").is_file():
                        await inputs.focus((900,225))
                        await inputs.text("testpassword")
                        x.click((1084,306))  # Save only
                    else:
                        x.click((1191,306))
                    await until(lambda: len(profiles()) == 2, proc)
                    assert profiles()[0]["kind"] == "openconnect"
                    assert profiles()[0]["gateway"] == "vpn.invalid"
                    assert profiles()[0]["protocol"] == "gp"
                    assert profiles()[0]["username"] == "fixture"
                    assert "testpassword" not in str(profiles())
                    assert counts["shells"] == 5 and not local_busy()
                result = {"result":"passed", "authenticated_shells":counts["shells"],
                          "sftp_listings":counts["listings"], "checks":["navigation hover, collapse, preview and pin",
                          "opening Scripts without SSH and preserving Assistant across tools",
                          "header AI and Account, Shift-click tool split and orientation",
                          "retained terminal screen and input alongside AI",
                          *(["pasted per-host key", "first-use host key: early key ignored, Cancel, fingerprint compared, trusted"]
                            if paste_key else ["process-wide identity file"]),
                          "two encrypted authenticated native PTYs",
                          "per-pane printable input and Return", "application Up arrow", "Ctrl+L", "Alt+X",
                          "per-pane native VT output via actual clipboard action", "native SFTP list",
                          "save, browse and remove directory bookmark", "create, cancel, review and run a script once", "current and saved folder SSH",
                          "review, cancel, start and stop local SSH forwarding", "save OpenConnect without activation"],
                          "scope":"private synthetic loopback only; no shell command execution"}
                (output / "result.json").write_text(json.dumps(result,indent=2)+"\n")
                print(json.dumps(result),flush=True)
        finally:
            if inputs:
                inputs.close()
            if proc:
                GUI.stop(proc)
            listener.close()
            await listener.wait_closed()


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("binary",type=Path)
    parser.add_argument("output_dir",type=Path)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--repair", action="store_true",
                      help="Repair a rejected synthetic Termix identity and retry (requires tkinter).")
    mode.add_argument("--workspace", action="store_true",
                        help="Check four PTYs, tab drag, restart and per-host tool drafts.")
    mode.add_argument("--paste-key", action="store_true",
                        help="Create the host and paste its synthetic SSH key in the editor (requires tkinter).")
    args=parser.parse_args()
    GUI.display_guard()
    binary=args.binary.resolve(strict=True)
    output=args.output_dir.resolve()
    output.mkdir(parents=True,exist_ok=True)
    if any(output.iterdir()):
        parser.error("output directory must be empty")
    x=GUI.X11()
    try:
        if (x.width,x.height)!=(1280,800):
            parser.error("reviewed test coordinates require a private 1280x800 display")
        asyncio.run(asyncio.wait_for(verify(binary,output,x,args.paste_key,args.workspace,args.repair),90))
    finally:
        x.close()


if __name__=="__main__":
    main()
