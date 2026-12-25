#!/opt/venv/bin/python
"""Save the whole of the current X display: screenshot FILE.png"""
import os
import sys

from PIL import ImageGrab

if len(sys.argv) != 2 or not os.environ.get("DISPLAY"):
    sys.exit("usage (under xvfb-run): screenshot FILE.png")
ImageGrab.grab(xdisplay=os.environ["DISPLAY"]).save(sys.argv[1])
