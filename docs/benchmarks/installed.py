"""Measure repeated launches of a private installed copy; discard only that copy's pages."""
import ctypes as C
import importlib.util
import mmap
import os
from pathlib import Path
import shutil
import sys
import tempfile


def resident_count(file):
    with mmap.mmap(file.fileno(), 0, access=mmap.ACCESS_COPY) as mapping:
        pages = (len(mapping) + mmap.PAGESIZE - 1) // mmap.PAGESIZE
        resident = (C.c_ubyte * pages)()
        ptr = C.c_void_p(C.addressof(C.c_char.from_buffer(mapping)))
        rc = C.CDLL(None, use_errno=True).mincore(ptr, C.c_size_t(len(mapping)), resident)
        if rc != 0:
            raise OSError(C.get_errno(), "mincore failed")
        return sum(value & 1 for value in resident)


def compare(args, x, run_id, root, plan):
    with binary_copy.open('rb') as private:
        os.posix_fadvise(private.fileno(), 0, 0, os.POSIX_FADV_DONTNEED)
        pages = resident_count(private)
    result = desktop.measure(args, x, run_id, root, binary_copy, plan)
    result["resident_executable_pages_before_launch"] = pages
    return result


if __name__ == "__main__":
    path = Path(__file__).resolve().parents[2] / "scripts" / "test-desktop.py"
    spec = importlib.util.spec_from_file_location("desktop", path)
    desktop = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(desktop)
    if len(sys.argv)<3 or "--cold-exe" not in sys.argv:
        raise SystemExit("Usage: installed.py BINARY EMPTY_DIRECTORY --cold-exe --interact [test-desktop.py options]")
    desktop.display_guard()
    exe = Path(sys.argv[1]).resolve(strict=True)
    with tempfile.TemporaryDirectory(dir=exe.parent) as tmp:
        binary_copy = Path(tmp) / "rs-termix"
        with exe.open("rb") as reader, binary_copy.open("xb") as writer:
            shutil.copyfileobj(reader, writer)
            writer.flush()
            binary_copy.chmod(0o700)
            os.fsync(writer.fileno())
        # Keep the same catalog, click and timing code. Only the executable lifecycle changes.
        desktop.run = compare
        desktop.main()
