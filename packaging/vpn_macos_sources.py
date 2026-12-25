"""Collect the exact Homebrew source archives and formulae used by the VPN pkg."""
import concurrent.futures
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tarfile
from urllib.parse import urlsplit

import vpn_bundle

# The standalone routing script is a Homebrew resource, not a separate keg.
# Pin it independently and never copy user-edited etc/vpnc files.
SCRIPT = "https://gitlab.com/openconnect/vpnc-scripts/-/raw/ce9e961bd0f6b867e1c7c35f78f6fb973f6ff101/vpnc-script"
SCRIPT_SHA = "f0c4d936a382f07711263242699b5e2d85d1ace37136bb78785d352997c17742"


def brew(*arguments):
    return subprocess.check_output(
        ["brew", *arguments], text=True,
        env={**os.environ, "HOMEBREW_NO_AUTO_UPDATE": "1"},
    ).strip()


def checked_download(urls, sha256, destination):
    if not re.fullmatch(r"[a-f0-9]{64}", sha256 or ""):
        raise ValueError("Missing verified source digest for " + destination.name)
    for url in urls:
        if not url.startswith("https://") or "#{" in url:
            continue
        result = subprocess.run([
            "/usr/bin/curl", "--proto", "=https", "--proto-redir", "=https",
            "--silent", "--show-error", "--location", "--fail", "--retry", "2",
            "--max-time", "100", "--output", str(destination), url,
        ])
        if result.returncode == 0:
            with destination.open("rb") as source:
                if hashlib.file_digest(source, "sha256").hexdigest() == sha256:
                    return url
        destination.unlink(missing_ok=True)
    raise RuntimeError("No verified source available for " + destination.name)


def notices(keg, archive, output):
    # Do not extract source trees or follow symlinks from source archives.
    for path in keg.iterdir():
        if re.match(r"^(license|copying|notice|copyright)", path.name, re.I) and path.is_file():
            shutil.copyfile(path, output / path.name)
    if tarfile.is_tarfile(archive):
        with tarfile.open(archive) as source:
            for member in source:
                parts = Path(member.name).parts
                if (len(parts) != 2 or not member.isfile() or member.size > 1024 * 1024
                        or not re.fullmatch(r"(?:copyright|license|copying|notice)[\w.-]*", parts[1], re.I)):
                    continue
                with source.extractfile(member) as data:
                    (output / parts[1]).write_bytes(data.read())


def collect_keg(row, destination, cellar):
    name = row["name"]
    if not re.fullmatch(r"[a-z0-9][a-z0-9+_.@-]*", name) or row["tap"] != "homebrew/core":
        raise ValueError("Expected an official Homebrew formula")
    version = row["versions"]["stable"]
    revision = row.get("revision", 0)
    keg = Path(brew("--prefix", name)).resolve(strict=True)
    if keg != cellar / name / (version + (f"_{revision}" if revision else "")):
        raise ValueError(f"Stale or mismatched keg for {name}. Reinstall its current bottle.")
    formula = keg / ".brew" / (name + ".rb")
    text = formula.read_text()
    output = destination / name
    output.mkdir()
    shutil.copyfile(formula, output / formula.name)
    stable = row["urls"]["stable"]
    url, checksum = stable["url"], stable["checksum"]
    if not checksum or checksum not in text:
        raise ValueError(f"Source pin for {name} differs from installed formula")
    filename = Path(urlsplit(url).path).name
    if not re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9._+-]+", filename):
        raise ValueError("Invalid upstream archive name")
    urls = [url, *re.findall(r'^\s*mirror\s+"(https://[^"]+)"', text, re.M)]
    if "gnu.org/" in url or "gnu.org/" in text:
        suffix = url.split("/gnu/")[-1]
        if "/" in suffix and "://" not in suffix:
            urls.extend("https://" + host + "/gnu/" + suffix
                        for host in ["ftp.gnu.org", "mirrors.kernel.org", "mirrors.ocf.berkeley.edu"])
    archive = output / filename
    verified = checked_download(urls, checksum, archive)
    notices(keg, archive, output)
    if name == "openvpn" and not all((output / text).is_file() for text in vpn_bundle.OPENVPN_LICENCES):
        raise ValueError("OpenVPN licence text is missing")
    record = dict(formula=name, version=version, revision=revision, license=row["license"],
                  url=verified, sha256=checksum, patches=row.get("patches", []))
    for index, patch in enumerate(record["patches"]):
        if patch.get("url"):
            checked_download([patch["url"]], patch.get("sha256"), output / f"patch-{index}")
    if name == "openconnect":
        checked_download([SCRIPT], SCRIPT_SHA, output / "vpnc-script")
        record["vpnc-script"] = {"url": SCRIPT, "sha256": SCRIPT_SHA}
    (output / "source.json").write_text(json.dumps(record, indent=2) + "\n")


def collect(formulae, destination):
    if not {"openconnect", "openvpn"} <= formulae:
        raise ValueError("OpenConnect and OpenVPN must be provided by Homebrew")
    cellar = Path(brew("--cellar")).resolve(strict=True)
    rows = json.loads(brew("info", "--json=v2", "--formula", *sorted(formulae)))["formulae"]
    if {row["name"] for row in rows} != formulae:
        raise ValueError("Incomplete set of source formulae")
    with concurrent.futures.ThreadPoolExecutor(max_workers=4) as workers:
        list(workers.map(lambda row: collect_keg(row, destination, cellar), rows))
