"""Compare two rs-termix builds on a private display, evicting only private copies.

Run paired.py BASELINE CURRENT OUTPUT --cold-exe --interact --runs 20.
Both copies use the current executable's filesystem. Each block of four
launches reverses order halfway through to sample both builds over time.
"""
import importlib.util
import os
from pathlib import Path
import shutil
import sys
import tempfile

import installed


def run(args, display, index, root, plan):
    name = ("baseline", "current", "current", "baseline")[index % 4]
    installed.binary_copy = copies[name]
    args.binary = sources[name]
    result = installed.compare(args, display, index, root, plan)
    result["build"] = name
    return result


if __name__ == "__main__":
    if len(sys.argv) < 4 or "--cold-exe" not in sys.argv:
        raise SystemExit(__doc__)
    path = Path(__file__).resolve().parents[2] / "scripts" / "test-desktop.py"
    spec = importlib.util.spec_from_file_location("desktop", path)
    desktop = installed.desktop = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(desktop)
    desktop.display_guard()
    sources = {"baseline": Path(sys.argv.pop(1)).resolve(strict=True),
               "current": Path(sys.argv[1]).resolve(strict=True)}
    with tempfile.TemporaryDirectory(dir=sources["current"].parent) as tmp:
        copies = {}
        for name, source in sources.items():
            copies[name] = Path(tmp) / name / "rs-termix"
            copies[name].parent.mkdir()
            with source.open("rb") as src, copies[name].open("xb") as dst:
                shutil.copyfileobj(src, dst)
                dst.flush()
                copies[name].chmod(0o700)
                os.fsync(dst.fileno())
        desktop.run = run
        desktop.main()
